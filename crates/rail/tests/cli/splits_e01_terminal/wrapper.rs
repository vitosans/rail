//! The shell inside the test PTY records terminal state around the foreground child.

pub(super) fn shell_command(binary: &str) -> String {
    // Catch group signals in the wrapper; restore defaults for the child.
    format!(
        r#"trap ':' INT QUIT
stty cols 120 rows 40 || exit 1
tty_path=$(tty) && before=$(stty -g) && pgid=$(ps -o pgid= -p "$$") || exit 1
printf 'QA_TTY=%s\nQA_BEFORE=%s\nQA_SHELL_PID=%s\nQA_PGID=%s\n' "$tty_path" "$before" "$$" "$pgid"
/bin/sh -c 'trap - INT QUIT; printf "QA_PID=%s\n" "$$"; exec "$@"' qa-child {binary}
result=$?
after=$(stty -g) || exit 1
printf '\nQA_EXIT=%s\nQA_AFTER=%s\n' "$result" "$after"
exit "$result""#
    )
}

#[test]
fn wrapper_frames_terminal_markers_with_or_without_utility_newlines() {
    let fixture = r#"
        tty() { printf '/dev/pts/7%s' "$ending"; }
        stty() { if [ "$1" = '-g' ]; then printf 'termios%s' "$ending"; fi; }
        ps() { printf ' 4242%s' "$ending"; }
    "#;
    let wrapper = shell_command("/bin/sh -c 'exit 17'");
    for ending in ["", "\n"] {
        let output = std::process::Command::new("/bin/sh")
            .args(["-c", &format!("{fixture}\n{wrapper}")])
            .env("ending", ending)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(17));
        let stdout = String::from_utf8(output.stdout).unwrap();
        for record in [
            "QA_TTY=/dev/pts/7",
            "QA_BEFORE=termios",
            "QA_PGID= 4242",
            "QA_EXIT=17",
            "QA_AFTER=termios",
        ] {
            assert!(
                stdout.lines().any(|line| line == record),
                "{record}: {stdout:?}"
            );
        }
    }
}
