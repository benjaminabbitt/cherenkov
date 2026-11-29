//! Installing a fake tool (a script a test writes, then a product call
//! executes) without the "text file busy" race.
//!
//! `execve` fails with ETXTBSY while any process holds the file open for
//! writing. A test thread that writes a script and closes it is not enough:
//! another test thread that `fork`s (every `Command::spawn`) between the
//! write's `open` and `close` gives its child a copy of the descriptor, which
//! the child keeps until its own `exec` closes it (close-on-exec). Renaming
//! the script into place does not help (the inode is the same), and a lock
//! only helps against the code that takes it.
//!
//! So [`install`] writes the script and then executes it in a probe mode
//! until the exec is accepted. Once the writer's descriptor is closed no new
//! holder can appear (a fork after the close copies nothing), so the first
//! accepted exec means every earlier holder has exec'd or exited, and the
//! product's own exec of the file cannot be refused.

use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// The environment variable that makes an installed script exit at once.
const PROBE: &str = "CHERENKOV_FAKE_TOOL_PROBE";
/// ETXTBSY.
const TEXT_FILE_BUSY: i32 = 26;
/// How long a holder gets to exec or exit before the install gives up.
const PATIENCE: Duration = Duration::from_secs(30);

/// Write `script` (a `#!` script) to `path`, make it executable, and return
/// only when executing it is accepted.
pub fn install(path: &Path, script: &str) {
    let (shebang, rest) = script
        .split_once('\n')
        .expect("a fake tool starts with a #! line");
    assert!(shebang.starts_with("#!"), "a fake tool starts with #!");
    let guard = if shebang.contains("python") {
        format!("import os as _os, sys as _sys\nif _os.environ.get(\"{PROBE}\"): _sys.exit(0)")
    } else {
        format!("[ -n \"${PROBE}\" ] && exit 0")
    };
    let guarded = format!("{shebang}\n{guard}\n{rest}");
    std::fs::write(path, guarded).expect("write the fake tool");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    wait_until_executable(path);
}

fn wait_until_executable(path: &Path) {
    let started = Instant::now();
    loop {
        match Command::new(path).env(PROBE, "1").output() {
            Ok(_) => return,
            Err(e) if is_busy(&e) && started.elapsed() < PATIENCE => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => panic!("the fake tool {} cannot be executed: {e}", path.display()),
        }
    }
}

fn is_busy(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(TEXT_FILE_BUSY) || error.kind() == ErrorKind::ExecutableFileBusy
}
