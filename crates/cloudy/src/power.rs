//! Keep the machine awake while a job runs. macOS idle sleep pauses a
//! scheduled run mid-upload; `caffeinate -i -w <pid>` holds an assertion
//! until this process exits. Elsewhere this does nothing: systemd timers
//! wake the machine themselves, and logind delays sleep for running jobs
//! only when asked (not needed for user jobs that resume after wake).

use std::process::Child;

pub struct KeepAwake(Option<Child>);

impl KeepAwake {
    /// Best effort: a missing caffeinate never blocks the job.
    pub fn start() -> Self {
        #[cfg(target_os = "macos")]
        {
            let child = std::process::Command::new("/usr/bin/caffeinate")
                .args(["-i", "-w", &std::process::id().to_string()])
                .stdin(std::process::Stdio::null())
                .spawn()
                .ok();
            Self(child)
        }
        #[cfg(not(target_os = "macos"))]
        Self(None)
    }
}

impl Drop for KeepAwake {
    fn drop(&mut self) {
        if let Some(c) = self.0.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
