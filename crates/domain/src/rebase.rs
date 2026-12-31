/// One instruction in an interactive rebase plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RebaseTodoAction {
    Pick,
    Reword,
    Edit,
    Squash,
    Drop,
    Fixup,
}

impl RebaseTodoAction {
    pub const ALL: [Self; 6] = [
        Self::Pick,
        Self::Reword,
        Self::Edit,
        Self::Squash,
        Self::Fixup,
        Self::Drop,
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
        }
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
}
