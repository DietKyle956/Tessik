//! Real-child process-tree spawn, kill, and Drop teardown tests.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tessik_agent::rpc::ProcessTreeChild;
use tessik_agent::rpc::connection::RpcChildHandle;

const HELPER_ENV: &str = "TESSIK_PROCESS_TREE_HELPER";
const DESCENDANT_ENV: &str = "TESSIK_PROCESS_TREE_DESCENDANT";
const PID_FILE_ENV: &str = "TESSIK_PROCESS_TREE_PID_FILE";
const CHILD_PID_FILE_ENV: &str = "TESSIK_PROCESS_TREE_CHILD_PID_FILE";

fn wait_for_file(path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = fs::read_to_string(path)
            && !text.trim().is_empty()
        {
            return text.trim().to_string();
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {}",
            path.display()
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_dead(pid: u32) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if !process_alive(pid) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn helper_command(mode: &str, dir: &Path) -> Command {
    let exe = std::env::current_exe().expect("current test executable");
    let pid_file = dir.join("descendant.pid");
    let child_pid_file = dir.join("child.pid");
    let mut command = Command::new(exe);
    command
        .arg("--exact")
        .arg("process_tree_helper")
        .arg("--nocapture")
        .env(HELPER_ENV, mode)
        .env(PID_FILE_ENV, &pid_file)
        .env(CHILD_PID_FILE_ENV, &child_pid_file)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

fn read_pids(dir: &Path) -> (u32, u32) {
    let descendant = wait_for_file(&dir.join("descendant.pid"))
        .parse::<u32>()
        .expect("descendant pid");
    let child = wait_for_file(&dir.join("child.pid"))
        .parse::<u32>()
        .expect("child pid");
    (child, descendant)
}

#[test]
#[allow(
    clippy::zombie_processes,
    reason = "the descendant is intentionally detached and reaped by the parent teardown test"
)]
fn process_tree_helper() {
    let Ok(mode) = std::env::var(HELPER_ENV) else {
        return;
    };
    let pid_file = PathBuf::from(std::env::var_os(PID_FILE_ENV).expect("pid file env"));
    let child_pid_file =
        PathBuf::from(std::env::var_os(CHILD_PID_FILE_ENV).expect("child pid file env"));
    let exe = std::env::current_exe().expect("current test executable");
    let mut descendant = Command::new(exe);
    descendant
        .arg("--exact")
        .arg("process_tree_descendant_helper")
        .arg("--nocapture")
        .env(DESCENDANT_ENV, "1")
        .env_remove(HELPER_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let descendant = descendant.spawn().expect("spawn descendant");
    fs::write(&pid_file, descendant.id().to_string()).expect("write descendant pid");
    fs::write(&child_pid_file, std::process::id().to_string()).expect("write child pid");
    match mode.as_str() {
        "wait" => loop {
            thread::sleep(Duration::from_secs(60));
        },
        "exit" => {}
        other => panic!("unknown process tree helper mode {other}"),
    }
}

#[test]
fn process_tree_descendant_helper() {
    if std::env::var_os(DESCENDANT_ENV).is_none() {
        return;
    }
    loop {
        thread::sleep(Duration::from_secs(60));
    }
}

#[cfg(target_os = "linux")]
fn process_alive(pid: u32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some((_, rest)) = stat.rsplit_once(')') else {
        return false;
    };
    !rest.trim_start().starts_with('Z')
}

#[cfg(all(unix, not(target_os = "linux")))]
fn process_alive(pid: u32) -> bool {
    Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut exit_code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut exit_code);
        CloseHandle(handle);
        ok != 0 && exit_code == STILL_ACTIVE as u32
    }
}

#[cfg(not(any(unix, windows)))]
fn process_alive(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
fn process_group_of(pid: u32) -> i32 {
    nix::unistd::getpgid(Some(nix::unistd::Pid::from_raw(pid as i32)))
        .expect("get process group")
        .as_raw()
}

#[cfg(unix)]
#[test]
fn unix_spawn_isolates_process_group_and_kill_kills_descendants() {
    use std::os::unix::process::ExitStatusExt;

    let dir = tempfile::tempdir().expect("tempdir");
    let mut tree = ProcessTreeChild::spawn(helper_command("wait", dir.path())).expect("spawn tree");
    let (child_pid, descendant_pid) = read_pids(dir.path());

    assert_eq!(process_group_of(child_pid), child_pid as i32);
    assert_eq!(process_group_of(descendant_pid), child_pid as i32);
    assert!(process_alive(descendant_pid));

    tree.kill().expect("kill process tree");
    let status = tree.wait().expect("wait for direct child");
    assert_eq!(status.signal(), Some(9));
    assert!(
        wait_for_dead(descendant_pid),
        "descendant {descendant_pid} survived process-tree kill"
    );
}

#[cfg(unix)]
#[test]
fn unix_kill_kills_descendants_after_direct_child_exited() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut tree = ProcessTreeChild::spawn(helper_command("exit", dir.path())).expect("spawn tree");
    let (child_pid, descendant_pid) = read_pids(dir.path());

    let status = tree.wait().expect("wait for direct child");
    assert_eq!(status.code(), Some(0));
    assert!(
        wait_for_dead(child_pid),
        "direct child {child_pid} was not reaped"
    );
    assert!(
        process_alive(descendant_pid),
        "descendant {descendant_pid} exited with the direct child"
    );
    assert_eq!(process_group_of(descendant_pid), child_pid as i32);

    tree.kill().expect("kill remaining process group");
    assert!(
        wait_for_dead(descendant_pid),
        "descendant {descendant_pid} survived kill after direct child exited"
    );
    tree.kill()
        .expect("killing an already-dead group ignores ESRCH");
}

#[cfg(unix)]
#[test]
fn unix_drop_kills_process_group_and_reaps_child() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tree = ProcessTreeChild::spawn(helper_command("wait", dir.path())).expect("spawn tree");
    let (child_pid, descendant_pid) = read_pids(dir.path());
    assert!(process_alive(descendant_pid));

    drop(tree);

    assert!(
        wait_for_dead(descendant_pid),
        "descendant {descendant_pid} survived Drop"
    );
    assert!(
        wait_for_dead(child_pid),
        "direct child {child_pid} was not killed and reaped on Drop"
    );
}

#[cfg(windows)]
#[test]
fn windows_kill_terminates_job_descendants() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut tree = ProcessTreeChild::spawn(helper_command("wait", dir.path())).expect("spawn tree");
    let (_child_pid, descendant_pid) = read_pids(dir.path());
    assert!(process_alive(descendant_pid));

    tree.kill().expect("terminate job object");
    let status = tree.wait().expect("wait for direct child");
    assert!(status.code().is_some());
    assert!(
        wait_for_dead(descendant_pid),
        "descendant {descendant_pid} survived TerminateJobObject"
    );
}

#[cfg(windows)]
#[test]
fn windows_kill_terminates_descendants_after_direct_child_exited() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut tree = ProcessTreeChild::spawn(helper_command("exit", dir.path())).expect("spawn tree");
    let (_child_pid, descendant_pid) = read_pids(dir.path());

    let status = tree.wait().expect("wait for direct child");
    assert_eq!(status.code(), Some(0));
    assert!(
        process_alive(descendant_pid),
        "descendant {descendant_pid} exited with the direct child"
    );

    tree.kill().expect("terminate remaining job processes");
    assert!(
        wait_for_dead(descendant_pid),
        "descendant {descendant_pid} survived job termination"
    );
}

#[cfg(windows)]
#[test]
fn windows_drop_closes_job_and_kills_descendants() {
    let dir = tempfile::tempdir().expect("tempdir");
    let tree = ProcessTreeChild::spawn(helper_command("wait", dir.path())).expect("spawn tree");
    let (_child_pid, descendant_pid) = read_pids(dir.path());
    assert!(process_alive(descendant_pid));

    drop(tree);

    assert!(
        wait_for_dead(descendant_pid),
        "descendant {descendant_pid} survived job close on Drop"
    );
}
