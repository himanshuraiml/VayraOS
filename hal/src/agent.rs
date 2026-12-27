//! Capability-gated AI agent tool-call guardrails (`no_std`).
//!
//! Ensures AI Daemon outputs never hold ambient authority: read-only summaries
//! run under `INVOKE_AI | READ`, while destructive or external actions require
//! both explicit capabilities and user confirmation.

use new_os_abi::Rights;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentAction {
    SummarizeNotifications,
    DraftReply,
    SendSms,
    DeleteFile,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentDecision {
    Allowed,
    RequiresUserConfirmation,
    Denied,
}

impl AgentAction {
    pub const fn required_rights(self) -> Rights {
        match self {
            Self::SummarizeNotifications | Self::DraftReply => Rights::INVOKE_AI.union(Rights::READ),
            Self::SendSms => Rights::INVOKE_AI.union(Rights::NET_OUT),
            Self::DeleteFile => Rights::INVOKE_AI.union(Rights::WRITE),
        }
    }

    pub const fn is_destructive_or_external(self) -> bool {
        matches!(self, Self::SendSms | Self::DeleteFile)
    }

    pub const fn authorize(self, held: Rights, user_confirmed: bool) -> AgentDecision {
        if !held.contains(self.required_rights()) {
            return AgentDecision::Denied;
        }
        if self.is_destructive_or_external() && !user_confirmed {
            return AgentDecision::RequiresUserConfirmation;
        }
        AgentDecision::Allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks_destructive_agent_actions_without_capability_and_confirmation() {
        let read_ai = Rights::INVOKE_AI.union(Rights::READ);
        assert_eq!(
            AgentAction::SummarizeNotifications.authorize(read_ai, false),
            AgentDecision::Allowed
        );
        assert_eq!(
            AgentAction::SendSms.authorize(read_ai, true),
            AgentDecision::Denied
        );
        let net_ai = Rights::INVOKE_AI.union(Rights::NET_OUT);
        assert_eq!(
            AgentAction::SendSms.authorize(net_ai, false),
            AgentDecision::RequiresUserConfirmation
        );
        assert_eq!(
            AgentAction::SendSms.authorize(net_ai, true),
            AgentDecision::Allowed
        );
    }
}
