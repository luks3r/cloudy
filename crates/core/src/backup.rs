//! Backup use case (ADR-0002): one restic snapshot of this machine, then
//! upkeep when due (retention + prune, integrity check + restore test of a
//! canary file), all recorded in the run history. Offline and locked-keychain
//! runs are skipped, not failed; `alert` raises those once they pile up.
//! Building and running restic is the adapter's job.

use crate::{
    config::{BackupConfig, Maintenance},
    error::{Error, IoContext},
    ports::{Clock, Event, Probe, Progress, ResticExit, Snapshots, StateStore},
    state::{BackupMarks, Job, Outcome, Run, State},
    types::{Days, ago},
};

/// Run a backup unless the provider refused uploads recently or the
/// repository cannot be reached. A dry run changes nothing, the run history
/// included.
pub fn run<B, St, C, P>(
    cfg: &BackupConfig,
    snapshots: &B,
    state: &St,
    clock: &C,
    progress: &P,
    dry_run: bool,
) -> Result<Run, Error>
where
    B: Snapshots,
    St: StateStore,
    C: Clock,
    P: Progress,
{
    let guard = state.lock().ctx(|| "acquire job lock".into())?;
    let mut st = state.load(&guard).ctx(|| "load state".into())?;
    let started = clock.now();
    let skip = |msg: String| Run::skipped(Job::Backup, &cfg.remote, started, msg);
    let fail = |msg: &str| Run {
        outcome: Outcome::Failed,
        message: Some(msg.into()),
        ..Run::skipped(Job::Backup, &cfg.remote, started, String::new())
    };

    let run = if let Some(msg) = st.quota_check(&cfg.remote, started) {
        skip(msg)
    } else {
        progress.event(Event::Step("probing repository"));
        match snapshots.probe() {
            Probe::Unreachable(e) => skip(format!("repository unreachable (offline?): {e}")),
            Probe::PasswordUnavailable(e) => {
                skip(format!("password unavailable (keychain locked?): {e}"))
            }
            Probe::NoRepository => fail("repository missing; run `cloudy init`"),
            Probe::WrongPassword => fail("the password does not open the repository"),
            Probe::Ready => snapshot(cfg, snapshots, &mut st, clock, progress, started, dry_run)?,
        }
    };
    if !dry_run {
        st.push(run.clone());
        state.save(&guard, &st).ctx(|| "save state".into())?;
    }
    Ok(run)
}

fn snapshot<B: Snapshots, C: Clock, P: Progress>(
    cfg: &BackupConfig,
    snapshots: &B,
    st: &mut State,
    clock: &C,
    progress: &P,
    started: u64,
    dry_run: bool,
) -> Result<Run, Error> {
    let canary = format!("cloudy canary {started}\n");
    progress.event(Event::Step("backing up"));
    let r = snapshots.backup(dry_run, &canary)?;
    let mut outcome = outcome(r.exit);
    if outcome == Outcome::QuotaExhausted && !dry_run {
        st.record_quota_hit(&cfg.remote, clock.now());
    }
    let mut message = match r.exit {
        ResticExit::Success => None,
        ResticExit::NoRepository => Some("repository missing; run `cloudy init`".into()),
        ResticExit::Partial => Some(detail("some files unreadable", &r.last_error)),
        ResticExit::QuotaExhausted => Some(detail("upload refused", &r.last_error)),
        ResticExit::Failed(Some(code)) => Some(detail(&format!("exit {code}"), &r.last_error)),
        ResticExit::Failed(None) => Some(detail("killed by signal", &r.last_error)),
    };
    if !dry_run && matches!(outcome, Outcome::Success | Outcome::Partial) {
        st.backup.last_success = Some(clock.now());
        st.backup.canary = Some(canary);
        let problems = upkeep(&cfg.maintenance, snapshots, &mut st.backup, clock, progress);
        if !problems.is_empty() {
            outcome = Outcome::Failed;
            message = Some(
                message
                    .into_iter()
                    .chain(problems)
                    .collect::<Vec<_>>()
                    .join("; "),
            );
        }
    }
    Ok(Run {
        job: Job::Backup,
        started,
        finished: clock.now(),
        remote: cfg.remote.rclone_remote.clone(),
        outcome,
        bytes_uploaded: if dry_run { 0 } else { r.bytes_added },
        snapshot_id: r.snapshot_id,
        message,
    })
}

fn due(last: Option<u64>, every: Days, now: u64) -> bool {
    last.is_none_or(|t| now.saturating_sub(t) >= every.secs())
}

/// Prune and check when due; returns what went wrong.
fn upkeep<B: Snapshots, C: Clock, P: Progress>(
    m: &Maintenance,
    snapshots: &B,
    marks: &mut BackupMarks,
    clock: &C,
    progress: &P,
) -> Vec<String> {
    let mut problems = Vec::new();
    let prune = !m.retention.is_empty() && due(marks.last_prune, m.prune_every_days, clock.now());
    let check = due(marks.last_check, m.check_every_days, clock.now());
    if prune || check {
        // Prune and check need an exclusive lock; one left by a killed run
        // would block them for good. A failure here shows up below.
        let _ = snapshots.unlock_stale();
    }
    if prune {
        progress.event(Event::Step("applying retention and pruning"));
        match snapshots.forget_and_prune() {
            Ok(()) => marks.last_prune = Some(clock.now()),
            Err(e) => problems.push(format!("retention/prune failed: {e}")),
        }
    }
    if check {
        progress.event(Event::Step("checking repository and test restore"));
        match verify(snapshots, marks.canary.as_deref()) {
            Ok(()) => marks.last_check = Some(clock.now()),
            Err(e) => problems.push(e),
        }
    }
    problems
}

fn verify<B: Snapshots>(snapshots: &B, expected: Option<&str>) -> Result<(), String> {
    snapshots
        .check()
        .map_err(|e| format!("integrity check failed: {e}"))?;
    let got = snapshots
        .read_canary()
        .map_err(|e| format!("restore test failed: {e}"))?;
    if Some(got.as_str()) == expected {
        Ok(())
    } else {
        Err("restore test failed: canary in the latest snapshot differs".into())
    }
}

/// Text for a desktop notification, when `run` needs the user: it failed,
/// or backups keep not happening (skips included) for `alert_after_days`.
pub fn alert(run: &Run, st: &State, alert_after: Days, now: u64) -> Option<String> {
    let msg = run.message.as_deref().unwrap_or("no details");
    if run.outcome == Outcome::Failed {
        return Some(format!("Backup failed: {msg}"));
    }
    let since = st.backup.last_success.or_else(|| {
        st.runs
            .iter()
            .find(|r| r.job == Job::Backup)
            .map(|r| r.started)
    })?;
    let age = now.saturating_sub(since);
    (run.outcome != Outcome::Success && run.outcome != Outcome::Partial && age > alert_after.secs())
        .then(|| format!("No successful backup for {}: {msg}", ago(age)))
}

/// One line for `cloudy health`, and whether backups are fine.
pub fn health(cfg: &BackupConfig, st: &State, now: u64) -> (bool, String) {
    let last_failed = st
        .last(Job::Backup)
        .is_some_and(|r| r.outcome == Outcome::Failed);
    let Some(t) = st.backup.last_success else {
        return (false, "backup: never succeeded".into());
    };
    let age = now.saturating_sub(t);
    let fresh = age <= cfg.maintenance.alert_after_days.secs();
    let mut line = format!("backup: last success {} ago", ago(age));
    if last_failed {
        line.push_str("; last run failed (cloudy status)");
    }
    (fresh && !last_failed, line)
}

fn detail(what: &str, last_error: &Option<String>) -> String {
    match last_error {
        Some(e) => format!("restic {what}: {e}"),
        None => format!("restic {what}"),
    }
}

const fn outcome(exit: ResticExit) -> Outcome {
    match exit {
        ResticExit::Success => Outcome::Success,
        ResticExit::Partial => Outcome::Partial,
        ResticExit::QuotaExhausted => Outcome::QuotaExhausted,
        ResticExit::NoRepository | ResticExit::Failed(_) => Outcome::Failed,
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        io,
        path::PathBuf,
    };

    use super::*;
    use crate::{
        config::Maintenance,
        fakes::Mem,
        ports::BackupReport,
        remote::{Profile, Remote},
        types::{AbsPath, DAY_SECS, NonEmpty, PackSizeMib},
    };

    #[derive(Default)]
    struct Fake {
        reports: RefCell<Vec<BackupReport>>,
        probe: RefCell<Option<Probe>>,
        stored_canary: RefCell<String>,
        calls: RefCell<Vec<&'static str>>,
        check_fails: Cell<bool>,
    }

    impl Snapshots for Fake {
        fn init(&self) -> Result<(), Error> {
            Ok(())
        }
        fn probe(&self) -> Probe {
            self.probe.borrow().clone().unwrap_or(Probe::Ready)
        }
        fn backup(&self, _: bool, canary: &str) -> Result<BackupReport, Error> {
            canary.clone_into(&mut self.stored_canary.borrow_mut());
            self.reports.borrow_mut().pop().ok_or_else(|| Error::Io {
                context: "spawn".into(),
                source: io::ErrorKind::NotFound.into(),
            })
        }
        fn unlock_stale(&self) -> Result<(), Error> {
            self.calls.borrow_mut().push("unlock");
            Ok(())
        }
        fn forget_and_prune(&self) -> Result<(), Error> {
            self.calls.borrow_mut().push("prune");
            Ok(())
        }
        fn check(&self) -> Result<(), Error> {
            self.calls.borrow_mut().push("check");
            if self.check_fails.get() {
                Err(Error::Other("pack damaged".into()))
            } else {
                Ok(())
            }
        }
        fn read_canary(&self) -> Result<String, Error> {
            Ok(self.stored_canary.borrow().clone())
        }
    }

    fn fake(exits: &[ResticExit]) -> Fake {
        let f = Fake::default();
        *f.reports.borrow_mut() = exits.iter().rev().map(|&e| report(e)).collect();
        f
    }

    fn report(exit: ResticExit) -> BackupReport {
        BackupReport {
            exit,
            snapshot_id: Some("abc".into()),
            bytes_added: 10,
            last_error: Some("boom".into()),
        }
    }

    fn cfg() -> BackupConfig {
        BackupConfig {
            remote: Remote {
                key: "g".into(),
                rclone_remote: "gdrive".into(),
                profile: Profile::Gdrive,
            },
            repo_path: "restic/{host}".parse().unwrap(),
            password_command: "true".parse().unwrap(),
            paths: NonEmpty::try_from(vec![AbsPath::try_from(PathBuf::from("/home")).unwrap()])
                .unwrap(),
            excludes: Vec::new(),
            exclude_files: Vec::new(),
            exclude_if_present: Vec::new(),
            exclude_markers: Vec::new(),
            tags: Vec::new(),
            pack_size_mib: PackSizeMib::MIN,
            maintenance: Maintenance {
                retention:
                    toml::from_str::<std::collections::BTreeMap<String, crate::types::Keep>>(
                        "daily = 7",
                    )
                    .unwrap()
                    .try_into()
                    .unwrap(),
                prune_every_days: Days(7),
                check_every_days: Days(30),
                check_subset: "1G".into(),
                alert_after_days: Days(2),
            },
        }
    }

    #[test]
    fn maps_exits_and_records() {
        let state = Mem::default();
        let clock = || 1000;
        let fake = fake(&[
            ResticExit::Success,
            ResticExit::Partial,
            ResticExit::NoRepository,
        ]);
        let ok = run(&cfg(), &fake, &state, &clock, &(), false).unwrap();
        assert_eq!(
            (ok.outcome, ok.bytes_uploaded, ok.message),
            (Outcome::Success, 10, None)
        );
        let partial = run(&cfg(), &fake, &state, &clock, &(), false).unwrap();
        assert_eq!(partial.outcome, Outcome::Partial);
        let missing = run(&cfg(), &fake, &state, &clock, &(), false).unwrap();
        assert_eq!(
            missing.message.as_deref(),
            Some("repository missing; run `cloudy init`")
        );
        assert_eq!(state.peek().unwrap().runs.len(), 3);
    }

    #[test]
    fn dry_run_records_nothing_and_skips_upkeep() {
        let state = Mem::default();
        let fake = fake(&[ResticExit::Success]);
        let r = run(&cfg(), &fake, &state, &|| 5, &(), true).unwrap();
        assert_eq!(r.bytes_uploaded, 0);
        assert!(state.peek().unwrap().runs.is_empty());
        assert!(fake.calls.borrow().is_empty());
    }

    #[test]
    fn refusal_blocks_the_next_day() {
        let state = Mem::default();
        let fake = fake(&[ResticExit::QuotaExhausted, ResticExit::Success]);
        assert_eq!(
            run(&cfg(), &fake, &state, &|| 100, &(), false)
                .unwrap()
                .outcome,
            Outcome::QuotaExhausted
        );
        assert_eq!(
            run(&cfg(), &fake, &state, &|| 200, &(), false)
                .unwrap()
                .outcome,
            Outcome::Skipped
        );
        assert_eq!(
            fake.reports.borrow().len(),
            1,
            "skipped run never called restic"
        );
    }

    #[test]
    fn offline_and_locked_keychain_skip() {
        let state = Mem::default();
        let fake = fake(&[]);
        for p in [
            Probe::Unreachable("dial tcp".into()),
            Probe::PasswordUnavailable("exit 44".into()),
        ] {
            *fake.probe.borrow_mut() = Some(p);
            assert_eq!(
                run(&cfg(), &fake, &state, &|| 9, &(), false)
                    .unwrap()
                    .outcome,
                Outcome::Skipped
            );
        }
        *fake.probe.borrow_mut() = Some(Probe::WrongPassword);
        assert_eq!(
            run(&cfg(), &fake, &state, &|| 9, &(), false)
                .unwrap()
                .outcome,
            Outcome::Failed
        );
    }

    #[test]
    fn upkeep_runs_when_due_and_restore_test_reads_canary() {
        let state = Mem::default();
        let fake = fake(&[
            ResticExit::Success,
            ResticExit::Success,
            ResticExit::Success,
        ]);
        let t0 = 10 * DAY_SECS;
        let r = run(&cfg(), &fake, &state, &|| t0, &(), false).unwrap();
        assert_eq!(r.outcome, Outcome::Success, "{r:?}");
        assert_eq!(*fake.calls.borrow(), ["unlock", "prune", "check"]);
        let marks = state.peek().unwrap().backup;
        assert_eq!(
            (marks.last_success, marks.last_prune, marks.last_check),
            (Some(t0), Some(t0), Some(t0))
        );

        // A day later nothing is due.
        fake.calls.borrow_mut().clear();
        run(&cfg(), &fake, &state, &|| t0 + DAY_SECS, &(), false).unwrap();
        assert!(fake.calls.borrow().is_empty());

        // A week later: prune only.
        run(&cfg(), &fake, &state, &|| t0 + 8 * DAY_SECS, &(), false).unwrap();
        assert_eq!(*fake.calls.borrow(), ["unlock", "prune"]);
    }

    #[test]
    fn reports_each_step() {
        struct Steps(std::cell::RefCell<Vec<String>>);
        impl Progress for Steps {
            fn event(&self, e: Event<'_>) {
                if let Event::Step(s) = e {
                    self.0.borrow_mut().push(s.into());
                }
            }
        }
        let steps = Steps(std::cell::RefCell::default());
        let fake = fake(&[ResticExit::Success]);
        run(&cfg(), &fake, &Mem::default(), &|| DAY_SECS, &steps, false).unwrap();
        assert_eq!(
            *steps.0.borrow(),
            [
                "probing repository",
                "backing up",
                "applying retention and pruning",
                "checking repository and test restore"
            ]
        );
    }

    #[test]
    fn failed_check_fails_the_run_and_stays_due() {
        let state = Mem::default();
        let fake = fake(&[ResticExit::Success, ResticExit::Success]);
        fake.check_fails.set(true);
        let r = run(&cfg(), &fake, &state, &|| 50, &(), false).unwrap();
        assert_eq!(r.outcome, Outcome::Failed);
        assert!(r.message.unwrap().contains("integrity check failed"));
        let st = state.peek().unwrap();
        assert_eq!(st.backup.last_check, None);
        assert_eq!(
            st.backup.last_success,
            Some(50),
            "the snapshot itself is fine"
        );
        assert_eq!(
            alert(&r_last(&st), &st, Days(2), 50).as_deref(),
            Some("Backup failed: integrity check failed: pack damaged")
        );
    }

    #[test]
    fn no_retention_never_prunes() {
        let state = Mem::default();
        let fake = fake(&[ResticExit::Success]);
        let mut c = cfg();
        c.maintenance.retention = crate::types::Retention::default();
        run(&c, &fake, &state, &|| 50, &(), false).unwrap();
        assert!(!fake.calls.borrow().contains(&"prune"));
    }

    fn r_last(st: &State) -> Run {
        st.last(Job::Backup).unwrap().clone()
    }

    #[test]
    fn alert_on_stale_skips_only() {
        let state = Mem::default();
        let fake = fake(&[ResticExit::Success]);
        run(&cfg(), &fake, &state, &|| 0, &(), false).unwrap();
        *fake.probe.borrow_mut() = Some(Probe::Unreachable("offline".into()));
        run(&cfg(), &fake, &state, &|| DAY_SECS, &(), false).unwrap();
        let st = state.peek().unwrap();
        assert_eq!(alert(&r_last(&st), &st, Days(2), DAY_SECS), None);
        let later = 3 * DAY_SECS;
        let alert_text = alert(&r_last(&st), &st, Days(2), later).unwrap();
        assert!(
            alert_text.starts_with("No successful backup for 3d"),
            "{alert_text}"
        );
        assert!(!health(&cfg(), &st, later).0);
        assert!(health(&cfg(), &st, DAY_SECS).0);
    }
}
