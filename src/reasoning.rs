use crate::engine::{Role, Settings};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Effort {
    Low,
    Medium,
    High,
    Xhigh,
    Max,
}
impl Effort {
    pub const ALL: [Self; 5] = [Self::Low, Self::Medium, Self::High, Self::Xhigh, Self::Max];
    pub fn api(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Low => "Basso",
            Self::Medium => "Medio",
            Self::High => "Alto",
            Self::Xhigh => "Molto alto",
            Self::Max => "Estremo",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.api() == value)
    }
    pub fn supported(self, model: &str) -> bool {
        // Documented GPT-6 family. Unknown models retain conservative low/medium/high choices.
        matches!(
            model,
            "gpt-6-luna"
                | "gpt-6.1-terra"
                | "gpt-6.1-sol"
                | "gpt-6.2-sol"
                | "gpt-6.2-astra"
                | "gpt-6-astra"
                | "gpt-6-sol"
        ) || self <= Self::High
    }
    pub fn deep(self) -> bool {
        self >= Self::High
    }
}
impl Settings {
    pub fn reasoning_for(&self, role: Role) -> Effort {
        self.reasoning.get(&role).copied().unwrap_or(match role {
            Role::Executor | Role::Learning => Effort::Low,
            _ => Effort::High,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn extreme_is_max_and_unknown_models_do_not_silently_support_it() {
        assert_eq!(Effort::Max.api(), "max");
        assert_eq!(Effort::parse("xhigh"), Some(Effort::Xhigh));
        assert!(Effort::Max.supported("gpt-6.2-sol"));
        assert!(!Effort::Max.supported("unknown"));
        assert!(Effort::High.supported("unknown"));
        assert!(Effort::parse("ultra").is_none());
    }
}
