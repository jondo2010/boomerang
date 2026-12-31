use super::Command;

/// Logical offsets in milliseconds, shared with the Script reactor.
pub(crate) const COMMANDS: [(u64, Command); 5] = [
    (100, Command::Person),
    (750, Command::Delay),
    (1150, Command::Delay),
    (2300, Command::Person),
    (3700, Command::Quit),
];
