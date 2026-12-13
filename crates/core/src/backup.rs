//! Backup use case (ADR-0002): one restic snapshot of this machine, recorded
//! in the run history. Building and running restic is the adapter's job.

use crate::{
    config::BackupConfig,
    error::{Error, IoContext},
    ports::{Clock, ResticExit, Snapshots, StateStore},
    state::{Job, Outcome, Run},
};

/// Run a backup unless the provider refused uploads recently. A dry run
/// changes nothing, the run history included.
pub fn run<B, St, C>(
    cfg: &BackupConfig,
    snapshots: &B,
    state: &St,
    clock: &C,
    dry_run: bool,
) -> Result<Run, Error>
where
    B: Snapshots,
    St: StateStore,
    C: Clock,
{
    let guard = state.lock().ctx(|| "acquire job lock".into())?;
    let mut st = state.load(&guard).ctx(|| "load state".into())?;
    let started = clock.now();

    let run = if let Some(msg) = st.quota_check(&cfg.remote, started) {
        Run::skipped(Job::Backup, &cfg.remote, started, msg)
    } else {
        let r = snapshots.backup(dry_run)?;
        let finished = clock.now();
        let outcome = outcome(r.exit);
        if outcome == Outcome::QuotaExhausted && !dry_run {
            st.record_quota_hit(&cfg.remote, finished);
        }
        let message = match r.exit {
            ResticExit::Success => None,
            ResticExit::NoRepository => Some("repository missing; run `cloudy init`".into()),
            ResticExit::Partial => Some(detail("some files unreadable", &r.last_error)),
            ResticExit::QuotaExhausted => Some(detail("upload refused", &r.last_error)),
            ResticExit::Failed(Some(code)) => Some(detail(&format!("exit {code}"), &r.last_error)),
            ResticExit::Failed(None) => Some(detail("killed by signal", &r.last_error)),
        };
        Run {
            job: Job::Backup,
            started,
            finished,
            remote: cfg.remote.rclone_remote.clone(),
            outcome,
            bytes_uploaded: if dry_run { 0 } else { r.bytes_added },
            snapshot_id: r.snapshot_id,
            message,
        }
    };
    if !dry_run {
        st.push(run.clone());
        state.save(&guard, &st).ctx(|| "save state".into())?;
    }
    Ok(run)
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
    use std::{cell::RefCell, io, path::PathBuf};

    use super::*;
    use crate::{
        fakes::Mem,
        ports::BackupReport,
        remote::{Profile, Remote},
        types::{AbsPath, NonEmpty, PackSizeMib},
    };

    struct Fake(RefCell<Vec<BackupReport>>);

    impl Snapshots for Fake {
        fn init(&self) -> Result<(), Error> {
            Ok(())
        }
        fn backup(&self, _: bool) -> Result<BackupReport, Error> {
            self.0.borrow_mut().pop().ok_or_else(|| Error::Io {
                context: "spawn".into(),
                source: io::ErrorKind::NotFound.into(),
            })
        }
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
            tags: Vec::new(),
            pack_size_mib: PackSizeMib::MIN,
        }
    }

    #[test]
    fn maps_exits_and_records() {
        let state = Mem::default();
        let clock = || 1000;
        let fake = Fake(RefCell::new(vec![
            report(ResticExit::NoRepository),
            report(ResticExit::Partial),
            report(ResticExit::Success),
        ]));
        let ok = run(&cfg(), &fake, &state, &clock, false).unwrap();
        assert_eq!(
            (ok.outcome, ok.bytes_uploaded, ok.message),
            (Outcome::Success, 10, None)
        );
        let partial = run(&cfg(), &fake, &state, &clock, false).unwrap();
        assert_eq!(partial.outcome, Outcome::Partial);
        let missing = run(&cfg(), &fake, &state, &clock, false).unwrap();
        assert_eq!(
            missing.message.as_deref(),
            Some("repository missing; run `cloudy init`")
        );
        assert_eq!(state.peek().unwrap().runs.len(), 3);
    }

    #[test]
    fn dry_run_records_nothing() {
        let state = Mem::default();
        let fake = Fake(RefCell::new(vec![report(ResticExit::Success)]));
        let r = run(&cfg(), &fake, &state, &|| 5, true).unwrap();
        assert_eq!(r.bytes_uploaded, 0);
        assert!(state.peek().unwrap().runs.is_empty());
    }

    #[test]
    fn refusal_blocks_the_next_day() {
        let state = Mem::default();
        let fake = Fake(RefCell::new(vec![
            report(ResticExit::Success),
            report(ResticExit::QuotaExhausted),
        ]));
        assert_eq!(
            run(&cfg(), &fake, &state, &|| 100, false).unwrap().outcome,
            Outcome::QuotaExhausted
        );
        assert_eq!(
            run(&cfg(), &fake, &state, &|| 200, false).unwrap().outcome,
            Outcome::Skipped
        );
        assert_eq!(fake.0.borrow().len(), 1, "skipped run never called restic");
    }
}
