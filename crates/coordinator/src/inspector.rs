use serde::{Deserialize, Serialize};

use crate::model::Fence;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RegisterNode {
    pub(crate) inspector_id: String,
    pub(crate) runner_id: String,
}

#[derive(Serialize)]
pub(crate) struct NodeRegistration {
    pub(crate) inspector_id: String,
    pub(crate) runner_id: String,
    pub(crate) registered_at: i64,
    pub(crate) next_sequence: i64,
}

#[derive(Deserialize)]
pub(crate) struct AppServerBinding {
    pub(crate) inspector_id: String,
    pub(crate) workspace_id: String,
    #[serde(flatten)]
    pub(crate) fence: Fence,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct InspectorReportIdentity {
    pub(crate) inspector_id: String,
    pub(crate) attempt_id: i64,
    pub(crate) sequence: i64,
    pub(crate) observed_at: i64,
    #[serde(flatten)]
    pub(crate) fence: Fence,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) workspace_id: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ObservationKind {
    Progress,
    BusinessWait,
    NoProgress,
    Failure,
}

impl ObservationKind {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::Progress => "progress",
            Self::BusinessWait => "business_wait",
            Self::NoProgress => "no_progress",
            Self::Failure => "failure",
        }
    }

    pub(crate) fn soft_alert(&self) -> Option<&'static str> {
        match self {
            Self::NoProgress => Some("no_progress"),
            Self::Failure => Some("repeated_failure"),
            Self::Progress | Self::BusinessWait => None,
        }
    }
}

#[derive(Deserialize, Serialize)]
pub(crate) struct Observation {
    #[serde(flatten)]
    pub(crate) identity: InspectorReportIdentity,
    pub(crate) kind: ObservationKind,
    pub(crate) detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) app_server: Option<AppServerProgress>,
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(crate) enum ObservationReport {
    Gap(ObservationGap),
    Sample(Observation),
}

#[derive(Deserialize)]
pub(crate) struct ObservationGap {
    pub(crate) kind: GapKind,
    pub(crate) workload: GapWorkload,
    pub(crate) inspector_id: String,
    pub(crate) attempt_id: i64,
    pub(crate) workspace_id: String,
    pub(crate) observed_at: i64,
    pub(crate) cause: GapCause,
    #[serde(flatten)]
    pub(crate) fence: Fence,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GapKind {
    ObservationInsufficient,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GapWorkload {
    AppServer,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum GapCause {
    ReportQueueUnavailable,
    TerminalReportDrainUnavailable,
    CoordinatorObservationDeliveryUnavailable,
}

impl GapCause {
    pub(crate) fn as_str(&self) -> &'static str {
        match self {
            Self::ReportQueueUnavailable => "report_queue_unavailable",
            Self::TerminalReportDrainUnavailable => "terminal_report_drain_unavailable",
            Self::CoordinatorObservationDeliveryUnavailable => {
                "coordinator_observation_delivery_unavailable"
            }
        }
    }
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct AppServerProgress {
    pub(crate) policy_version: String,
    pub(crate) phase: String,
    pub(crate) marker: String,
    pub(crate) step: String,
    pub(crate) last_progress_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) wait_until: Option<i64>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct CommandReceipt {
    #[serde(flatten)]
    pub(crate) identity: InspectorReportIdentity,
    pub(crate) exit_observed: bool,
    pub(crate) observation: String,
}

#[derive(Deserialize)]
pub(crate) struct CommandReceiptInput {
    #[serde(flatten)]
    pub(crate) report: CommandReceipt,
    pub(crate) receipt_state: Option<ReceiptState>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ReceiptState {
    NodeReceived,
    ExitTimeout,
    NodeRejected,
}

#[derive(Serialize)]
pub(crate) struct StopCommand {
    pub(crate) id: i64,
    pub(crate) attempt_id: i64,
    pub(crate) runner_id: String,
    pub(crate) generation: i64,
    pub(crate) role_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) workspace_id: Option<String>,
    pub(crate) kind: &'static str,
    pub(crate) issued_at: i64,
}

#[derive(Serialize)]
pub(crate) struct SoftAlert {
    pub(crate) id: i64,
    pub(crate) attempt_id: i64,
    pub(crate) kind: String,
    pub(crate) detail: String,
    pub(crate) created_at: i64,
}
