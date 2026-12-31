/// One instruction in an interactive rebase plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebaseTodoAction {
    Pick,
    Reword,
    Edit,
    Squash,
    Drop,
    Fixup,
    /// Fold this commit into the previous one like `Fixup`, but ask the
    /// message editor for a new combined message (Git `fixup -c`).
    FixupWithMessage,
    /// Replay this commit normally, then emit a standalone `break` after it so
    /// Git pauses before processing the next todo command.
    PickAndBreak,
    /// Replay this commit normally, then emit a standalone `exec <command>`
    /// using the instruction's shell command before the next todo command.
    PickAndExec,
}

impl RebaseTodoAction {
    pub const ALL: [Self; 9] = [
        Self::Pick,
        Self::Reword,
        Self::Edit,
        Self::Squash,
        Self::Fixup,
        Self::FixupWithMessage,
        Self::Drop,
        Self::PickAndBreak,
        Self::PickAndExec,
    ];

    /// The command word Git expects in `git-rebase-todo`.
    pub fn git_command(self) -> &'static str {
        match self {
            Self::Pick => "pick",
            Self::Reword => "reword",
            Self::Edit => "edit",
            Self::Squash => "squash",
            Self::Drop => "drop",
            Self::Fixup => "fixup",
            Self::FixupWithMessage => "fixup -c",
            // The standalone `break` command is emitted on the following line
            // by the interactive planner, after this pick.
            Self::PickAndBreak => "pick",
            Self::PickAndExec => "pick",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Pick => "Pick",
            Self::Reword => "Reword",
            Self::Edit => "Edit",
            Self::Squash => "Squash",
            Self::Drop => "Drop",
            Self::Fixup => "Fixup",
            Self::FixupWithMessage => "Fixup -c",
            Self::PickAndBreak => "Break",
            Self::PickAndExec => "Exec",
        }
    }

    /// Whether building a Git todo list must insert a standalone `break` line
    /// after this instruction's commit command.
    pub fn inserts_break_after(self) -> bool {
        self == Self::PickAndBreak
    }

    /// Whether building a Git todo list must insert a standalone `exec` line
    /// after this instruction's commit command using its shell command.
    pub fn needs_exec_command(self) -> bool {
        self == Self::PickAndExec
    }

    /// Whether Git must stop for the application message editor after the
    /// commit has been replayed (or staged for a combined commit).
    pub fn needs_message_editor(self) -> bool {
        matches!(self, Self::Reword | Self::Squash | Self::FixupWithMessage)
    }

    pub fn next(self) -> Self {
        let index = Self::ALL
            .iter()
            .position(|action| *action == self)
            .unwrap_or(0);
        Self::ALL[(index + 1) % Self::ALL.len()]
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RebaseTodoInstruction {
    pub commit_oid: String,
    pub action: RebaseTodoAction,
    /// Single-line shell command for `PickAndExec`; must be `None` for every
    /// other action.
    pub exec_command: Option<String>,
}
