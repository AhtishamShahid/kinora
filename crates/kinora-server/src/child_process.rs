//! Child processes on Windows.

use std::process::Command;

/// Start `command` without the console window Windows opens for the console programs of a program
/// that has none, such as the desktop app.
pub fn hide_window(command: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}
