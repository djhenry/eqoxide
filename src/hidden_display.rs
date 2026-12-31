//! Tells whether the window this client opens can be seen by anyone.
//!
//! Agents run the windowed client inside `gamescope --backend headless`: it renders (so
//! screenshots work) but nothing is shown, so nothing should be heard either. Inside gamescope the
//! environment is the same for every backend, so the only difference is its command line.

/// Whether an ancestor of this process is a gamescope with the headless backend. `false` where
/// there is no `/proc` to ask.
pub fn inside_headless_compositor() -> bool {
    any_ancestor_is_headless_gamescope(std::process::id(), |pid| {
        let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        Some((cmdline, parent_of(&stat)?))
    })
}

/// The parent pid in a `/proc/<pid>/stat` line.
fn parent_of(stat: &str) -> Option<u32> {
    // the command name is in parentheses and may itself hold spaces or parentheses
    let (_, after_name) = stat.rsplit_once(')')?;
    after_name.split_whitespace().nth(1)?.parse().ok()
}

/// Walks up from `pid`. `read` gives a process's NUL-separated command line and its parent pid.
fn any_ancestor_is_headless_gamescope(
    pid: u32,
    read: impl Fn(u32) -> Option<(Vec<u8>, u32)>,
) -> bool {
    let mut pid = pid;
    while pid > 1 {
        let Some((cmdline, parent)) = read(pid) else { break };
        if is_headless_gamescope(&cmdline) {
            return true;
        }
        pid = parent;
    }
    false
}

fn is_headless_gamescope(cmdline: &[u8]) -> bool {
    let mut args = cmdline.split(|&b| b == 0);
    let program = args.next().and_then(|p| p.rsplit(|&b| b == b'/').next());
    if program != Some(b"gamescope") {
        return false;
    }
    let options: Vec<&[u8]> = args.take_while(|&a| a != b"--").collect();
    options.iter().any(|&a| a == b"--headless" || a == b"--backend=headless")
        || options.windows(2).any(|w| w[0] == b"--backend" && w[1] == b"headless")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A process chain, child first: the walk starts at pid 100 and ends at pid 1.
    fn chain(cmdlines: &[&[&str]]) -> bool {
        any_ancestor_is_headless_gamescope(100, |pid| {
            let i = 100u32.checked_sub(pid)? as usize;
            let argv = cmdlines.get(i)?;
            let cmdline = argv.iter().flat_map(|a| a.bytes().chain([0])).collect();
            let parent = if i + 1 == cmdlines.len() { 1 } else { pid - 1 };
            Some((cmdline, parent))
        })
    }

    #[test]
    fn a_headless_gamescope_ancestor_is_found() {
        assert!(chain(&[
            &["/x/eqoxide", "--agent-socket", "a.sock"],
            &["gamescopereaper", "--", "sh"],
            &["gamescope", "--backend", "headless", "-W", "1600", "--", "sh"],
            &["bash"],
        ]));
        assert!(chain(&[&["eqoxide"], &["/usr/bin/gamescope", "--backend=headless"]]));
        assert!(chain(&[&["eqoxide"], &["gamescope", "--headless", "--", "eqoxide"]]));
    }

    #[test]
    fn a_visible_session_is_not_hidden() {
        assert!(!chain(&[&["eqoxide"], &["bash"], &["konsole"]]));
        assert!(!chain(&[&["eqoxide"], &["gamescope", "--backend", "sdl", "--", "eqoxide"]]));
        assert!(!chain(&[&["eqoxide"], &["gamescope", "-f", "--", "eqoxide"]]));
    }

    #[test]
    fn only_gamescopes_own_options_count() {
        // the client's flag, after `--`, says nothing about the compositor
        assert!(!chain(&[&["eqoxide"], &["gamescope", "--", "eqoxide", "--headless"]]));
        assert!(!chain(&[&["eqoxide", "--headless"], &["bash"]]));
    }

    #[test]
    fn the_parent_is_read_past_a_command_name_with_spaces_and_parentheses() {
        assert_eq!(parent_of("42 (a) b) S 7 42 42 0"), Some(7));
        assert_eq!(parent_of("garbage"), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn this_process_has_a_readable_parent() {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        assert_eq!(parent_of(&stat), Some(std::os::unix::process::parent_id()));
    }
}
