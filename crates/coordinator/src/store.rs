pub(crate) mod asset_catalog;
pub(crate) mod asset_tasks;
pub(crate) mod defects;
pub(crate) mod delivery;
pub(crate) mod fix_impact;
pub(crate) mod group_delivery;
pub(crate) mod group_repeat;
pub(crate) mod human;
mod inspector;
mod plan;
mod repeat;
mod report;
mod review;
mod rule_change;
pub(crate) mod runner_auth;
pub(crate) mod seal_regression;
mod tool_broker;
mod work_control;
pub(crate) mod task_lifecycle;
pub(crate) mod workbench;
pub(crate) mod workbench_accounts;
mod workbench_overview;
pub(crate) mod projects;
pub(crate) mod delegation;
pub(crate) mod project_execution_nodes;
mod role_skills;
pub(crate) mod evolution;
pub(crate) mod walks;
mod native_read;
pub(crate) mod master_case_planning;
pub(crate) mod intake_profiles;
mod master_case_project_questions;
pub(crate) mod master_case_project_cards;
pub(crate) mod knowledge_sources;
mod task_agent_assignment;
pub(crate) mod external_inspector;
pub(crate) mod runtime_assist;
pub(crate) mod runtime_authorization;
pub(crate) mod dingtalk_integration;
mod dingtalk_credentials;
pub(crate) mod trusted_channel_identities;
mod managed_credentials;
pub(crate) mod runtime_fixture;
mod project_memory;
mod memory_feedback;
pub(crate) mod project_index;
pub(crate) mod knowledge_runner;
pub(crate) mod project_agent_log;
pub(crate) mod agent_observation;
mod agent_config;
mod checklist_admin;
pub(crate) mod checklist;
pub(crate) mod checklist_provider;
pub(crate) mod checklist_reply;
pub(crate) mod workbench_publication;
pub(crate) mod workbench_scopes;
pub(crate) mod workspace_auth;
pub(crate) mod workspace_memberships;
pub(crate) mod workspace_duties;
pub(crate) mod workspace_duty_appointments;
pub(crate) mod workspace_business_duties;
pub(crate) mod workspace_project_duties;
pub(crate) mod workspace_duty_authority_sources;
pub(crate) mod workspace_roles;
pub(crate) mod workspace_delegation;
pub(crate) mod workspace_delivery;
pub(crate) mod workspace_direct;
pub(crate) mod workspace_scope;
pub(crate) mod workspace_skills;
pub(crate) mod conversation_records;
pub(crate) mod execution_nodes;
pub(crate) mod enrolled_inspector;
pub(crate) mod shared_codex_turn;
pub(crate) mod execution_node_verification;
pub(crate) mod master_intake;
pub(crate) mod master_attribution;
pub(crate) mod master_cases;
pub(crate) mod master_status_query;
pub(crate) mod master_assist_bridge;
pub(crate) mod master_intents;
pub(crate) mod shared_case_actions;
mod master_bot_commands;
mod master_auto_review;
pub(crate) mod master_routes;
pub(crate) mod master_pilot_sender;
pub(crate) mod master_case_resume;
mod master_conversation_records;
pub(crate) mod master_project_planning;
pub(crate) mod master_scheduler;
pub(crate) mod master_planning_reconciliation;
pub(crate) mod master_planning_release;
pub(crate) mod master_questions;
pub(crate) mod master_notifications;
pub(crate) mod object_projection;
mod conversation_recovery_fence;

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::evidence::{self, digest, valid_digest};
use crate::human_api::HumanActor;
use crate::model::{
    Asset, AssetRevision, AssetWithdrawal, AttemptHistory, Checkpoint, Claim, ClaimRequest, Error,
    EvidenceUpload, Fence, Intake, IssuedManifest, LoadFailed, Loaded, OutboxEntry, OutboxQuery,
    Outcome, Release, Requeue, Revoke, RoleId, Submission, Task,
};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};

const LEASE_SECONDS: i64 = 30;

pub(crate) struct Store {
    db: Connection,
    evidence_dir: PathBuf,
    conversation_fence: Option<conversation_recovery_fence::Fence>,
    conversation_body_enabled: bool,
    automatic_leader_project: Option<String>,
    workspace_direct_enabled: bool,
    workspace_product_session: bool,
    master_fixture_app: Option<String>,
    master_trial: Option<master_intake::TrialScope>,
    master_group_window: i64,
}

struct Attempt {
    task_id: i64,
    status: String,
    lease_expires_at: i64,
    outcome: Option<String>,
    evidence: Option<String>,
}

const CONVERSATION_RETENTION_SECONDS: i64 = 180 * 24 * 60 * 60;

impl Store {
    fn migrate_through_72(tx: &Transaction<'_>, version: i64) -> Result<(), Error> {
        if version == 0 {
            tx.execute_batch(include_str!("schema.sql"))?;
        }
        if version < 2 {
            tx.execute_batch(include_str!("outbox.sql"))?;
        }
        if version < 3 {
            tx.execute_batch(include_str!("evidence_uploads.sql"))?;
        }
        if version < 4 {
            tx.execute_batch(include_str!("asset_withdrawals.sql"))?;
        }
        if version < 5 {
            tx.execute_batch(include_str!("roles.sql"))?;
        }
        if version < 6 {
            tx.execute_batch(include_str!("inspector.sql"))?;
        }
        if version < 7 {
            tx.execute_batch(include_str!("delivery.sql"))?;
        }
        if version < 8 {
            tx.execute_batch(include_str!("review.sql"))?;
        }
        if version < 9 {
            tx.execute_batch(include_str!("repeats.sql"))?;
        }
        if version < 10 {
            tx.execute_batch(include_str!("asset_catalog.sql"))?;
        }
        if version < 11 {
            tx.execute_batch(include_str!("plans.sql"))?;
        }
        if version < 12 {
            tx.execute_batch(include_str!("report.sql"))?;
        }
        if version < 13 {
            tx.execute_batch(include_str!("asset_tasks.sql"))?;
        }
        if version < 14 {
            tx.execute_batch(include_str!("human_auth.sql"))?;
        }
        if version < 15 {
            tx.execute_batch(include_str!("plan_clarifications.sql"))?;
        }
        if version < 16 {
            tx.execute_batch(include_str!("role_assets.sql"))?;
        }
        if version < 17 {
            tx.execute_batch(include_str!("manifest_contract.sql"))?;
        }
        if version < 18 {
            tx.execute_batch(include_str!("work_control.sql"))?;
        }
        if version < 19 {
            tx.execute_batch(include_str!("defects.sql"))?;
        }
        if version < 20 {
            tx.execute_batch(include_str!("acceptance_decisions.sql"))?;
        }
        if version < 21 {
            tx.execute_batch(include_str!("tool_broker.sql"))?;
        }
        if version < 22 {
            tx.execute_batch(include_str!("repeat_defect_waits.sql"))?;
        }
        if version < 23 {
            tx.execute_batch(include_str!("runner_revocations.sql"))?;
        }
        if version < 24 {
            tx.execute_batch(include_str!("plan_item_waits.sql"))?;
        }
        if version < 25 {
            tx.execute_batch(include_str!("formal_rule_changes.sql"))?;
        }
        if version < 26 {
            tx.execute_batch(include_str!("group_delivery.sql"))?;
        }
        if version < 27 {
            tx.execute_batch(include_str!("seal_regressions.sql"))?;
        }
        if version < 28 {
            tx.execute_batch(include_str!("group_repeats.sql"))?;
        }
        if version < 29 {
            tx.execute_batch(include_str!("fix_impact.sql"))?;
        }
        if version < 30 {
            tx.execute_batch(include_str!("grouped_formal_rule_changes.sql"))?;
        }
        if version < 31 {
            tx.execute_batch(include_str!("store/workspace_scope.sql"))?;
            tx.execute_batch(include_str!("store/workspace_auth.sql"))?;
            tx.execute_batch(include_str!("store/workspace_delivery.sql"))?;
        }
        if version < 32 {
            tx.execute_batch(include_str!("store/workspace_cutover.sql"))?;
            if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
                return Err(Error::Internal(
                    "foreign key check failed during Workspace migration".into(),
                ));
            }
        }
        if version < 33 {
            tx.execute_batch(include_str!("store/workbench_accounts.sql"))?;
            tx.pragma_update(None, "user_version", 33)?;
        }
        if version < 34 {
            tx.execute_batch(include_str!("store/workbench_recovery.sql"))?;
            tx.pragma_update(None, "user_version", 34)?;
        }
        if version < 35 {
            tx.execute_batch(include_str!("store/workbench_superadmin.sql"))?;
            tx.pragma_update(None, "user_version", 35)?;
        }
        if version < 36 {
            tx.execute_batch(include_str!("store/workbench_password_reset.sql"))?;
            tx.pragma_update(None, "user_version", 36)?;
        }
        if version < 37 {
            tx.execute_batch(include_str!("store/workbench_scope_catalog.sql"))?;
            tx.pragma_update(None, "user_version", 37)?;
        }
        if version < 38 {
            tx.execute_batch(include_str!("inspector_app_server.sql"))?;
            tx.pragma_update(None, "user_version", 38)?;
        }
        if version < 39 {
            tx.execute_batch(include_str!("inspector_observation_gaps.sql"))?;
            tx.pragma_update(None, "user_version", 39)?;
        }
        if version < 40 {
            tx.execute_batch(include_str!("store/workspace_roles.sql"))?;
            tx.pragma_update(None, "user_version", 40)?;
        }
        if version < 41 {
            tx.execute_batch(include_str!("store/workspace_delegation.sql"))?;
            tx.pragma_update(None, "user_version", 41)?;
        }
        if version < 42 {
            tx.execute_batch(include_str!("store/workspace_access_v58_4.sql"))?;
            tx.pragma_update(None, "user_version", 42)?;
        }
        if version < 43 {
            tx.execute_batch(include_str!("store/workspace_memberships.sql"))?;
            tx.pragma_update(None, "user_version", 43)?;
        }
        if version < 44 {
            tx.execute_batch(include_str!("store/workspace_duties.sql"))?;
            tx.pragma_update(None, "user_version", 44)?;
        }
        if version < 45 {
            tx.execute_batch(include_str!("store/workspace_duty_appointments.sql"))?;
            tx.pragma_update(None, "user_version", 45)?;
        }
        if version < 46 {
            tx.execute_batch(include_str!("store/workspace_business_duties.sql"))?;
            tx.pragma_update(None, "user_version", 46)?;
        }
        if version < 47 {
            tx.execute_batch(include_str!("store/workspace_authorized_operations.sql"))?;
            tx.pragma_update(None, "user_version", 47)?;
        }
        if version < 48 {
            tx.execute_batch(include_str!("store/workspace_duty_authority_sources.sql"))?;
            tx.pragma_update(None, "user_version", 48)?;
        }
        if version < 49 {
            tx.execute_batch(include_str!("store/operations_receipts.sql"))?;
            tx.pragma_update(None, "user_version", 49)?;
        }
        if version < 50 {
            tx.execute_batch(include_str!("store/conversation_records.sql"))?;
            tx.pragma_update(None, "user_version", 50)?;
        }
        if version < 51 {
            tx.execute_batch(include_str!("store/conversation_sender_source.sql"))?;
            tx.pragma_update(None, "user_version", 51)?;
        }
        if version < 52 {
            tx.execute_batch(conversation_recovery_fence::CREATE_STATE)?;
            tx.pragma_update(None, "user_version", 52)?;
        }
        if version < 53 {
            tx.execute_batch(include_str!("store/master_intake.sql"))?;
            tx.pragma_update(None, "user_version", 53)?;
        }
        if version < 54 {
            tx.execute_batch(include_str!("store/master_attribution.sql"))?;
            tx.pragma_update(None, "user_version", 54)?;
        }
        if version < 55 {
            tx.execute_batch(include_str!("store/master_project_planning.sql"))?;
            tx.pragma_update(None, "user_version", 55)?;
        }
        if version < 56 {
            tx.execute_batch(include_str!("store/master_scheduler.sql"))?;
            tx.pragma_update(None, "user_version", 56)?;
        }
        if version < 57 {
            tx.execute_batch(include_str!("store/master_planning_reconciliation.sql"))?;
            tx.pragma_update(None, "user_version", 57)?;
        }
        if version < 58 {
            tx.execute_batch(include_str!("store/master_planning_release.sql"))?;
            tx.pragma_update(None, "user_version", 58)?;
        }
        if version < 59 {
            tx.execute_batch(include_str!("store/master_questions.sql"))?;
            tx.pragma_update(None, "user_version", 59)?;
        }
        if version < 60 {
            tx.execute_batch(include_str!("store/master_notifications.sql"))?;
            tx.pragma_update(None, "user_version", 60)?;
        }
        if version < 61 {
            tx.execute_batch(include_str!("store/master_model_receipts.sql"))?;
            tx.pragma_update(None, "user_version", 61)?;
        }
        if version < 62 {
            tx.execute_batch(include_str!("store/master_question_materials.sql"))?;
            tx.pragma_update(None, "user_version", 62)?;
        }
        if version < 63 {
            tx.execute_batch(include_str!("store/master_archive_notifications.sql"))?;
            tx.pragma_update(None, "user_version", 63)?;
        }
        if version < 64 {
            tx.execute_batch(include_str!("store/master_intake_clarification.sql"))?;
            tx.pragma_update(None, "user_version", 64)?;
        }
        if version < 65 {
            tx.execute_batch(include_str!("store/master_routes.sql"))?;
            tx.pragma_update(None, "user_version", 65)?;
        }
        if version < 66 {
            tx.execute_batch(include_str!("store/master_conversation_records.sql"))?;
            tx.pragma_update(None, "user_version", 66)?;
        }
        if version < 67 {
            tx.execute_batch(include_str!("store/execution_nodes.sql"))?;
            tx.pragma_update(None, "user_version", 67)?;
        }
        if version < 68 {
            tx.execute_batch(include_str!("store/execution_node_verification.sql"))?;
            tx.pragma_update(None, "user_version", 68)?;
        }
        if version < 69 {
            tx.execute_batch(include_str!("store/execution_node_production.sql"))?;
            tx.pragma_update(None, "user_version", 69)?;
        }
        if version < 70 {
            tx.execute_batch(include_str!("store/master_pilot_sender.sql"))?;
            tx.pragma_update(None, "user_version", 70)?;
        }
        if version < 71 {
            tx.execute_batch(include_str!("store/master_case_resume.sql"))?;
            tx.pragma_update(None, "user_version", 71)?;
        }
        if version < 72 {
            tx.execute_batch(include_str!("store/knowledge_sources.sql"))?;
            tx.pragma_update(None, "user_version", 72)?;
        }
        Ok(())
    }

    pub(crate) fn open(path: &Path, evidence_dir: PathBuf) -> Result<Self, Error> {
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(5))?;
        let needs_workspace_cutover =
            db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))? < 32;
        db.pragma_update(None, "foreign_keys", !needs_workspace_cutover)?;
        if needs_workspace_cutover {
            db.pragma_update(None, "legacy_alter_table", true)?;
        }
        db.query_row("PRAGMA journal_mode = WAL", [], |r| r.get::<_, String>(0))?;
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let version = tx.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))?;
        if !matches!(version, 0..=132) {
            return Err(Error::Internal(format!(
                "unsupported schema version {version}"
            )));
        }
        Self::migrate_through_72(&tx, version)?;
        if version < 73 {
            tx.execute_batch(include_str!("store/project_description.sql"))?;
            tx.pragma_update(None, "user_version", 73)?;
        }
        if version < 74 {
            tx.execute_batch(include_str!("store/third_batch.sql"))?;
            tx.pragma_update(None, "user_version", 74)?;
        }
        if version < 75 {
            tx.execute_batch(include_str!("store/runtime_authorization.sql"))?;
            tx.pragma_update(None, "user_version", 75)?;
        }
        if version < 76 {
            tx.execute_batch(include_str!("store/runtime_fixture.sql"))?;
            tx.pragma_update(None,"user_version",76)?;
        }
        if version < 77 {
            tx.execute_batch(include_str!("store/dingtalk_integration.sql"))?;
            tx.pragma_update(None, "user_version", 77)?;
        }
        if version < 78 {
            tx.execute_batch(include_str!("store/dingtalk_workspace_credentials.sql"))?;
            tx.pragma_update(None, "user_version", 78)?;
        }
        if version < 79 {
            tx.execute_batch(include_str!("store/dingtalk_managed_inbox.sql"))?;
            tx.pragma_update(None, "user_version", 79)?;
        }
        if version < 80 {
            tx.execute_batch(include_str!("store/task_lifecycle.sql"))?;
            tx.pragma_update(None, "user_version", 80)?;
        }
        if version < 81 {
            tx.execute_batch(include_str!("store/shared_codex_turn.sql"))?;
            tx.pragma_update(None, "user_version", 81)?;
        }
        if version < 82 {
            tx.execute_batch(include_str!("store/trusted_channel_identities.sql"))?;
            tx.pragma_update(None, "user_version", 82)?;
        }
        if version < 83 {
            tx.execute_batch(include_str!("store/master_cases.sql"))?;
            tx.pragma_update(None, "user_version", 83)?;
        }
        if version < 84 {
            tx.execute_batch(include_str!("store/master_case_followup.sql"))?;
            tx.pragma_update(None, "user_version", 84)?;
        }
        if version < 85 {
            tx.execute_batch(include_str!("store/master_case_delivery.sql"))?;
            tx.pragma_update(None, "user_version", 85)?;
        }
        if version < 86 {
            tx.execute_batch(include_str!("store/master_bot_commands.sql"))?;
            tx.pragma_update(None, "user_version", 86)?;
        }
        if version < 87 {
            tx.execute_batch(include_str!("store/workbench_account_deletion.sql"))?;
            tx.pragma_update(None, "user_version", 87)?;
        }
        // Compatibility recovery can restore the legacy view without lowering the schema.
        let legacy_pilot_permissions = version == 88 && tx.query_row(
            "SELECT instr(sql, 'r.principal_id=m.principal_id AND r.sealed_at IS NULL')=0
             FROM sqlite_schema WHERE type='view' AND name='workspace_role_permissions'",
            [],
            |r| r.get::<_, bool>(0),
        )?;
        if version < 88 || legacy_pilot_permissions {
            tx.execute_batch(include_str!("store/workspace_permissions_after_pilot_seal.sql"))?;
            tx.pragma_update(None, "user_version", 88)?;
        }
        tx.execute(
            "UPDATE conversation_segments SET retention_seconds=?1 WHERE retention_seconds<>?1",
            [CONVERSATION_RETENTION_SECONDS],
        )?;
        tx.execute("UPDATE conversation_messages SET transmission='unknown',attempt_deadline=NULL
            WHERE transmission='dispatching' AND logical_key LIKE 'managed-bot:reply:%'", [])?;
        if version < 89 {
            tx.execute_batch(include_str!("store/project_execution_nodes.sql"))?;
            tx.pragma_update(None, "user_version", 89)?;
        }
        if version < 90 {
            tx.execute_batch(include_str!("store/master_case_project_questions.sql"))?;
            tx.pragma_update(None, "user_version", 90)?;
        }
        if version < 91 {
            tx.execute_batch(include_str!("store/master_case_project_cards.sql"))?;
            tx.pragma_update(None, "user_version", 91)?;
        }
        if version < 92 {
            tx.execute_batch(include_str!("store/master_activity_dispatch.sql"))?;
            tx.pragma_update(None, "user_version", 92)?;
        }
        if version < 93 {
            tx.execute_batch(include_str!("store/agent_observation.sql"))?;
            tx.pragma_update(None,"user_version",93)?;
        }
        if version < 94 {
            tx.execute_batch(include_str!("store/checklist_admin.sql"))?;
            tx.execute_batch(include_str!("store/checklist_runtime.sql"))?;
            tx.execute("INSERT INTO checklist_seed(id,body) VALUES(1,?1)",[include_str!("store/checklist_seed.json")])?;
            tx.execute_batch(include_str!("store/info_checklist.sql"))?;
            tx.pragma_update(None,"user_version",94)?;
        }
        if version < 95 {
            tx.execute_batch(include_str!("store/checklist_link.sql"))?;
            tx.execute_batch(include_str!("store/checklist_provider.sql"))?;
            tx.execute_batch(include_str!("store/checklist_reply.sql"))?;
            tx.pragma_update(None,"user_version",95)?;
        }
        if version < 96 {
            tx.execute_batch(managed_credentials::SCHEMA)?;
            tx.pragma_update(None,"user_version",96)?;
        }
        if version < 97 {
            tx.execute_batch(include_str!("store/shared97.sql"))?;
            tx.execute_batch(include_str!("store/intents97.sql"))?;
            tx.execute_batch("CREATE TABLE master_pending_supplements(
                case_id INTEGER PRIMARY KEY REFERENCES master_cases(id),
                work_id INTEGER NOT NULL UNIQUE REFERENCES master_planning_work(id),
                actor TEXT NOT NULL,expected_version INTEGER NOT NULL,build TEXT NOT NULL,
                scope TEXT NOT NULL,source TEXT,operation TEXT NOT NULL,received_at INTEGER NOT NULL,
                status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending','applied','stale')));")?;
            tx.pragma_update(None,"user_version",97)?;
        }
        if version < 98 {
            tx.execute_batch(include_str!("store/shared98.sql"))?;
            tx.pragma_update(None, "user_version", 98)?;
        }
        if version < 99 {
            tx.execute_batch(include_str!("store/git_verify99.sql"))?;
            tx.pragma_update(None, "user_version", 99)?;
        }
        if version < 100 {
            tx.execute_batch(include_str!("store/skills100.sql"))?;
            tx.pragma_update(None,"user_version",100)?;
        }
        if version < 101 {
            tx.execute_batch(include_str!("store/reuse101.sql"))?;
            tx.pragma_update(None,"user_version",101)?;
        }
        if version < 102 {
            tx.execute_batch(include_str!("store/native102.sql"))?;
            tx.pragma_update(None,"user_version",102)?;
        }
        if version < 103 {
            tx.execute_batch("CREATE TABLE master_case_completions(
              case_id INTEGER PRIMARY KEY REFERENCES master_cases(id),case_version INTEGER NOT NULL,
              task_id INTEGER NOT NULL UNIQUE REFERENCES tasks(id),work_id INTEGER NOT NULL UNIQUE REFERENCES master_planning_work(id),
              attempt_id INTEGER NOT NULL UNIQUE REFERENCES attempts(id),summary TEXT NOT NULL,created_at INTEGER NOT NULL);")?;
            tx.pragma_update(None,"user_version",103)?;
        }
        if version < 104 {
            tx.execute_batch(include_str!("store/retired_trial_grants.sql"))?;
            tx.execute_batch(include_str!("store/case_delivery_projection.sql"))?;
            tx.pragma_update(None,"user_version",104)?;
        }
        if version < 105 {
            tx.execute_batch(include_str!("store/public_ids.sql"))?;
            tx.pragma_update(None,"user_version",105)?;
        }
        if version<106 {
            tx.execute_batch(include_str!("store/semantic.sql"))?;
            tx.pragma_update(None,"user_version",106)?;
        }
        if version<107 {
            tx.execute_batch("CREATE TABLE master_link_reviews(
              receipt_id INTEGER PRIMARY KEY REFERENCES master_material_refs(receipt_id),
              work_id INTEGER REFERENCES master_planning_work(id),generation INTEGER,reviewed_at INTEGER);")?;
            tx.pragma_update(None,"user_version",107)?;
        }
        if version<108 {
            tx.execute_batch("CREATE TABLE agent_material_reads(
              receipt_id INTEGER PRIMARY KEY REFERENCES master_link_reviews, state TEXT NOT NULL,
              version TEXT,story TEXT,tool_receipt TEXT, observed_at INTEGER NOT NULL,
              verdict TEXT,reason TEXT, UNIQUE(tool_receipt));")?;
            tx.pragma_update(None,"user_version",108)?;
        }
        if version<109{
            tx.execute_batch("CREATE TABLE agent_role_guides(workspace TEXT,role TEXT,version INTEGER,body TEXT NOT NULL,actor TEXT NOT NULL,created INTEGER NOT NULL,PRIMARY KEY(workspace,role,version));")?;
            tx.pragma_update(None,"user_version",109)?;
        }
        if version<110 {
            tx.execute_batch("CREATE TABLE shadow_policy(space TEXT PRIMARY KEY,revision INTEGER NOT NULL,remaining INTEGER NOT NULL CHECK(remaining>=0));
            CREATE TABLE shadow_results(fingerprint TEXT PRIMARY KEY,space TEXT NOT NULL,event INTEGER NOT NULL,report TEXT NOT NULL,created_at INTEGER NOT NULL,actor TEXT NOT NULL);
            CREATE INDEX shadow_scope ON shadow_results(space,created_at);")?;
            tx.pragma_update(None,"user_version",110)?;
        }
        if version<111 {
            tx.execute_batch("CREATE TABLE master_session_routes(receipt_id INTEGER PRIMARY KEY REFERENCES dingtalk_integration_receipts(id),deadline INTEGER NOT NULL,sealed BLOB NOT NULL);
            CREATE TRIGGER retire_session_route AFTER INSERT ON master_case_delivery_attempts BEGIN
                DELETE FROM master_session_routes WHERE receipt_id=(SELECT origin_receipt_id FROM master_case_delivery_intents WHERE delivery_key=NEW.delivery_key);
            END;
            CREATE TABLE master_reply_replays(receipt_id INTEGER PRIMARY KEY REFERENCES dingtalk_integration_receipts(id),epoch INTEGER NOT NULL,observed_ms INTEGER NOT NULL);")?;
            tx.pragma_update(None,"user_version",111)?;
        }
        if version<112 {
            tx.execute_batch("CREATE TABLE master_material_choices(
              receipt_id INTEGER PRIMARY KEY REFERENCES master_bot_command_receipts(receipt_id),
              thread_key TEXT NOT NULL, answered_by INTEGER UNIQUE REFERENCES master_bot_command_receipts(receipt_id),
              closed INTEGER NOT NULL DEFAULT 0);
              CREATE UNIQUE INDEX open_material_choice ON master_material_choices(thread_key) WHERE closed=0;")?;
            tx.pragma_update(None,"user_version",112)?;
        }
        if version<113 {
            tx.execute_batch("CREATE TABLE evolution_walks(
                id TEXT PRIMARY KEY, space TEXT NOT NULL REFERENCES workspaces(id), actor TEXT NOT NULL,
                request_key TEXT NOT NULL, input TEXT NOT NULL, basis TEXT NOT NULL,
                created_at INTEGER NOT NULL, status TEXT NOT NULL, used INTEGER NOT NULL DEFAULT 0,
                UNIQUE(space,actor,request_key));
                CREATE TABLE evolution_walk_events(id INTEGER PRIMARY KEY, walk TEXT NOT NULL REFERENCES evolution_walks(id), payload TEXT NOT NULL);
                CREATE INDEX walk_timeline ON evolution_walk_events(walk,id);
                CREATE TABLE evolution_walk_issues(id INTEGER PRIMARY KEY,space TEXT NOT NULL,code TEXT NOT NULL, UNIQUE(space,code));
                CREATE TABLE evolution_walk_findings(issue INTEGER NOT NULL REFERENCES evolution_walk_issues(id),walk TEXT NOT NULL REFERENCES evolution_walks(id),PRIMARY KEY(issue,walk));")?;
            tx.pragma_update(None,"user_version",113)?;
        }
        if version<114 {
            tx.execute_batch(include_str!("store/nodes114.sql"))?;
            tx.pragma_update(None,"user_version",114)?;
        }
        if version<115 {
            tx.execute_batch(include_str!("store/team115.sql"))?;
            tx.pragma_update(None,"user_version",115)?;
        }
        if version<116 {
            tx.execute_batch(include_str!("store/ma49.sql"))?;
            tx.pragma_update(None,"user_version",116)?;
        }
        if version<117 {
            tx.execute_batch(include_str!("store/browser_feedback.sql"))?;
            tx.pragma_update(None,"user_version",117)?;
        }
        if version<118 {
            tx.execute_batch(include_str!("store/browser_requirements.sql"))?;
            tx.pragma_update(None,"user_version",118)?;
        }
        if version<119 {
            tx.execute_batch(include_str!("store/browser_facts.sql"))?;
            tx.pragma_update(None,"user_version",119)?;
        }
        if version<120 {
            tx.execute_batch(include_str!("store/object_projection120.sql"))?;
            tx.pragma_update(None,"user_version",120)?;
        }
        if version<121 {
            tx.execute_batch(include_str!("store/object_projection121.sql"))?;
            tx.pragma_update(None,"user_version",121)?;
        }
        if version<122 {
            tx.execute_batch(include_str!("store/runtime_assist122.sql"))?;
            tx.pragma_update(None,"user_version",122)?;
        }
        if version<123 {
            let has_affinity_cols = tx
                .prepare("PRAGMA table_info(runtime_assist_requests)")?
                .query_map([], |r| r.get::<_, String>(1))?
                .collect::<rusqlite::Result<Vec<_>>>()?
                .iter()
                .any(|c| c == "source_attempt_id");
            if !has_affinity_cols {
                tx.execute_batch(include_str!("store/runtime_assist123.sql"))?;
            } else {
                tx.execute_batch(
                    "CREATE UNIQUE INDEX IF NOT EXISTS uq_runtime_assist_active_slot
                     ON runtime_assist_requests(task_id, activity_id, target_origin)
                     WHERE state IN ('pending', 'in_progress', 'verifying', 'interrupted');",
                )?;
            }
            tx.pragma_update(None,"user_version",123)?;
        }
        if version < 124 {
            tx.execute_batch(include_str!("store/wave4_s124.sql"))?;
            tx.pragma_update(None, "user_version", 124)?;
        }
        if version < 125 {
            tx.execute_batch(include_str!("store/external_inspector_s125.sql"))?;
            tx.pragma_update(None, "user_version", 125)?;
        }
        if version < 126 {
            tx.execute_batch(include_str!("store/master_case_basis126.sql"))?;
            tx.pragma_update(None, "user_version", 126)?;
        }
        if version < 127 {
            tx.execute_batch(include_str!("store/runtime_assist_dingtalk127.sql"))?;
            tx.pragma_update(None, "user_version", 127)?;
        }
        if version < 128 {
            tx.execute_batch(include_str!("store/agent_exec128.sql"))?;
            tx.pragma_update(None, "user_version", 128)?;
        }
        if version<129 {
            tx.execute_batch(include_str!("store/agent_review129.sql"))?;
            tx.pragma_update(None,"user_version",129)?;
        }
        if version<130 {
            tx.execute_batch(include_str!("store/agent_recovery130.sql"))?;
            tx.pragma_update(None,"user_version",130)?;
        }
        if version<131 {
            tx.execute_batch("CREATE TABLE assist_dialog(
             assist_id TEXT NOT NULL REFERENCES runtime_assist_requests(id), version INTEGER NOT NULL,
             actor TEXT NOT NULL, kind TEXT NOT NULL, body TEXT NOT NULL,created_at INTEGER NOT NULL,
             UNIQUE(assist_id,version,actor,kind,body));
             CREATE UNIQUE INDEX assist_dialog_decision ON assist_dialog(assist_id,version) WHERE kind='decision';")?;
            tx.pragma_update(None,"user_version",131)?;
        }
        if version<132 {
            tx.execute_batch(include_str!("store/project_memory.sql"))?;
            tx.pragma_update(None,"user_version",132)?;
        }
        tx.execute_batch("INSERT INTO evolution_walk_events(walk,payload)
            SELECT id,json_object('kind','coverage','status','uncovered','title','未完成路径','text','平台重启，保留已采集的证据','at',unixepoch()) FROM evolution_walks WHERE status='running';
            INSERT INTO evolution_walk_events(walk,payload)
            SELECT id,json_object('kind','done','status','failed','text','平台重启，未自动重放','at',unixepoch()) FROM evolution_walks WHERE status='running';
            UPDATE evolution_walks SET status='failed' WHERE status='running';")?;
        managed_credentials::import_referenced(&tx)?;
        agent_config::activate(&tx,crate::unix_seconds()?)?;
        intake_profiles::activate(&tx,crate::unix_seconds()?)?;
        tx.execute("UPDATE master_bot_command_receipts SET delivery='unknown' WHERE delivery='dispatching'", [])?;
        tx.execute("UPDATE master_case_delivery_attempts SET state='unknown' WHERE state='dispatching'",[])?;
        tx.execute("UPDATE trusted_channel_generic_replies SET state='unknown' WHERE state='dispatching'", [])?;
        tx.execute("UPDATE runtime_assist_dingtalk_deliveries SET state='unknown' WHERE state='dispatching'", [])?;
        shared_codex_turn::require_recovery_closed(&tx)?;
        workspace_duty_authority_sources::sync_sources(&tx, crate::unix_seconds()?)?;
        tx.execute(
            "UPDATE tool_operations SET state = 'unknown' WHERE state = 'dispatching'",
            [],
        )?;
        tx.commit()?;
        db.pragma_update(None, "foreign_keys", true)?;
        db.pragma_update(None, "legacy_alter_table", false)?;
        db.pragma_update(None, "secure_delete", true)?;
        Ok(Self {
            db,
            evidence_dir,
            conversation_fence: None,
            conversation_body_enabled: true,
            automatic_leader_project: None,
            workspace_direct_enabled: false,
            workspace_product_session: false,
            master_fixture_app: None,
            master_trial: None,
            master_group_window: 60,
        })
    }

    pub(crate) fn set_automatic_leader_project(&mut self, project: String) -> Result<(), Error> {
        if !valid_text(&project, 128) {
            return Err(Error::BadRequest("invalid automatic Leader project"));
        }
        self.automatic_leader_project = Some(project);
        Ok(())
    }

    pub(crate) fn intake(&mut self, request: Intake, now: i64) -> Result<(Task, bool), Error> {
        if request
            .source
            .starts_with(workspace_scope::INTAKE_SOURCE_PREFIX)
        {
            return Err(Error::BadRequest("source is reserved for workspace intake"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if workspace_roles::role_authority(&tx)? {
            return Err(Error::Forbidden("legacy intake credentials cannot authorize role-managed tasks"));
        }
        let result = Self::intake_in_transaction(
            &tx,
            self.automatic_leader_project.as_deref(),
            request,
            now,
        )?;
        tx.commit()?;
        Ok(result)
    }

    fn intake_in_transaction(
        tx: &Transaction<'_>,
        automatic_leader_project: Option<&str>,
        request: Intake,
        now: i64,
    ) -> Result<(Task, bool), Error> {
        if !valid_text(&request.project_id, 128)
            || !valid_text(&request.source, 128)
            || request.source == review::INTERNAL_SOURCE
            || request.source == repeat::INTERNAL_SOURCE
            || request.source == plan::INTERNAL_SOURCE
            || request.source == asset_tasks::INTERNAL_SOURCE
            || request.source == defects::INTERNAL_SOURCE
            || request.source == rule_change::INTERNAL_SOURCE
            || request.source == seal_regression::INTERNAL_SOURCE
            || request.source == fix_impact::INTERNAL_SOURCE
            || request.role_id == crate::model::RoleId::Repeator
            || request.role_id == crate::model::RoleId::Asset
            || !valid_text(&request.external_id, 256)
            || !valid_text(&request.objective, 16_384)
        {
            return Err(Error::BadRequest("invalid intake fields"));
        }

        let created = tx.execute(
            "INSERT INTO tasks (project_id, source, external_id, objective, status, created_at, role_id)
             VALUES (?1, ?2, ?3, ?4, 'received', ?5, ?6)
             ON CONFLICT (source, external_id) DO NOTHING",
            params![
                request.project_id,
                request.source,
                request.external_id,
                request.objective,
                now,
                request.role_id.as_str(),
            ],
        )? == 1;
        let task = tx.query_row(
            "SELECT id, project_id, objective, status, created_at, outcome, blocked_reason, role_id FROM tasks
             WHERE source = ?1 AND external_id = ?2",
            params![request.source, request.external_id],
            read_task,
        )?;
        if task.project_id != request.project_id
            || task.objective != request.objective
            || task.role_id != request.role_id.as_str()
        {
            return Err(Error::Conflict(
                "intake identity already has different content",
            ));
        }
        if created {
            event(tx, task.id, None, "received", now)?;
            if task.role_id == crate::model::RoleId::Leader.as_str()
                && automatic_leader_project == Some(task.project_id.as_str())
            {
                plan::schedule_initial(tx, task.id, &task.objective, now)?;
            }
        }
        let task = get_task(tx, task.id)?;
        Ok((task, created))
    }

    pub(crate) fn get(&self, id: i64) -> Result<Task, Error> {
        get_task(&self.db, id)
    }

    pub(crate) fn get_mcp_synthetic_task(&self, id: i64, project_id: &str) -> Result<Task, Error> {
        if workspace_roles::role_authority(&self.db)? {
            return Err(Error::Forbidden("legacy MCP credentials cannot authorize role-managed tasks"));
        }
        self.db.query_row(
            "SELECT id, project_id, objective, status, created_at, outcome, blocked_reason, role_id
             FROM tasks WHERE id = ?1 AND project_id = ?2 AND source = ?3 AND role_id = 'test-worker'",
            params![id, project_id, crate::mcp_api::INTERNAL_SOURCE], read_task,
        ).optional()?.ok_or(Error::NotFound)
    }

    pub(crate) fn history(&self, task: i64) -> Result<Vec<AttemptHistory>, Error> {
        self.get(task)?;
        let mut query = self.db.prepare(
            "SELECT id, runner_id, generation, status, lease_expires_at, outcome, evidence, load_failure, manifest, role_id, workspace_id, load_provenance, manifest_envelope
             FROM attempts WHERE task_id = ?1 ORDER BY generation",
        )?;
        let mut rows = query.query([task])?;
        let mut attempts = Vec::new();
        while let Some(row) = rows.next()? {
            let evidence = row.get::<_, Option<String>>(6)?;
            let manifest = row.get::<_, Option<String>>(8)?;
            let role_id: String = row.get(9)?;
            let envelope: Option<String> = row.get(12)?;
            let envelope = envelope.as_deref().map(serde_json::from_str).transpose()?;
            let manifest = manifest
                .as_deref()
                .map(serde_json::from_str)
                .transpose()?
                .map(|assets_manifest| IssuedManifest {
                    assets_manifest,
                    role_id: role_id.clone(),
                    envelope,
                });
            attempts.push(AttemptHistory {
                id: row.get(0)?,
                runner_id: row.get(1)?,
                generation: row.get(2)?,
                status: row.get(3)?,
                lease_expires_at: row.get(4)?,
                outcome: row.get(5)?,
                evidence: serde_json::from_str(evidence.as_deref().unwrap_or("[]"))?,
                load_failure: row.get(7)?,
                role_id,
                workspace_id: row.get(10)?,
                manifest,
                load_provenance: serde_json::from_str(&row.get::<_, String>(11)?)?,
            });
        }
        Ok(attempts)
    }

    pub(crate) fn outbox(&self, query: OutboxQuery) -> Result<Vec<OutboxEntry>, Error> {
        let after = query.after.unwrap_or(0);
        let limit = query.limit.unwrap_or(100);
        if after < 0 || !(1..=100).contains(&limit) {
            return Err(Error::BadRequest("invalid outbox page parameters"));
        }
        let mut statement = self.db.prepare(
            "SELECT o.id, e.kind, t.id, COALESCE(t.project_id,''), e.attempt_id, e.at, o.status
             FROM outbox o JOIN events e ON e.id = o.id JOIN tasks t ON t.id = e.task_id
             WHERE o.id > ?1 ORDER BY o.id LIMIT ?2",
        )?;
        let rows = statement.query_map(params![after, limit], |row| {
            Ok(OutboxEntry {
                id: row.get(0)?,
                kind: row.get(1)?,
                task_id: row.get(2)?,
                project_id: row.get(3)?,
                attempt_id: row.get(4)?,
                created_at: row.get(5)?,
                status: row.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub(crate) fn release(
        &mut self,
        id: i64,
        request: Release,
        now: i64,
        actor: &HumanActor,
    ) -> Result<Task, Error> {
        self.release_with_basis(id, request, now, actor, None)
    }

    pub(crate) fn release_with_basis(
        &mut self,
        id: i64,
        request: Release,
        now: i64,
        actor: &HumanActor,
        waiting_basis: Option<(i64, String)>,
    ) -> Result<Task, Error> {
        if !valid_text(&request.expectation, 16_384) || request.manifest.assets.len() > 128 {
            return Err(Error::BadRequest("invalid release fields"));
        }
        if serde_json::from_str::<serde_json::Value>(&request.expectation)
            .is_ok_and(|value| value["kind"] == "leader_input")
        {
            return Err(Error::BadRequest(
                "automatic Leader input must be issued by the coordinator",
            ));
        }
        let mut seen = HashSet::new();
        for asset in &request.manifest.assets {
            if !valid_asset(asset) || !seen.insert(&asset.id) {
                return Err(Error::BadRequest("invalid or duplicate asset"));
            }
        }
        crate::role_assets::validate_manifest(&request.manifest.assets)?;
        let assets_json = serde_json::to_vec(&request.manifest.assets)?;
        if !valid_digest(&request.manifest.digest)
            || digest(&assets_json) != request.manifest.digest
        {
            return Err(Error::BadRequest(
                "manifest digest must match the serialized asset list",
            ));
        }
        let manifest = serde_json::to_string(&request.manifest)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        task_lifecycle::ensure_dispatch(&tx,id)?;
        let task = get_task(&tx, id)?;
        if task.role_id == RoleId::Leader.as_str() && task.project_id.is_empty() {
            return Err(Error::Conflict("workspace direct Leader uses planning-only dispatch"));
        }
        rule_change::require_frozen_expectation(&tx, id, &request.expectation)?;
        let planning_input = if task.role_id == RoleId::Leader.as_str() {
            plan::rule_release_input(&tx, id, &task.objective, &request.manifest.digest)?
        } else {
            None
        };
        let released_expectation = planning_input.as_deref().unwrap_or(&request.expectation);
        let waiting_plan: Option<(i64, i64)> = tx.query_row(
            "SELECT i.version, (SELECT max(p.version) FROM leader_plans p WHERE p.task_id = i.task_id)
             FROM leader_plan_items i WHERE i.worker_task_id = ?1 AND i.item_wait_reason IS NOT NULL",
            [id], |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional()?;
        match (waiting_plan, waiting_basis.as_ref()) {
            (Some((version, current)), Some((expected, basis)))
                if version == *expected && version == current && valid_text(basis, 2_048) =>
            {
                let prior: Option<String> = tx
                    .query_row(
                        "SELECT basis_reference FROM plan_item_wait_releases WHERE task_id = ?1",
                        [id],
                        |row| row.get(0),
                    )
                    .optional()?;
                if prior.as_ref().is_some_and(|prior| prior != basis) {
                    return Err(Error::Conflict(
                        "the waiting work item was released with a different basis",
                    ));
                }
            }
            (None, None) => {}
            _ => {
                return Err(Error::Conflict(
                    "waiting work item release requires its current plan version and new basis",
                ));
            }
        }
        if repeat::issued_context(&tx, id)?.is_some() {
            return Err(Error::Conflict(
                "repeat dispatch inputs are frozen by its schedule",
            ));
        }
        if seal_regression::claim_context(&tx, id)?.is_some() {
            return Err(Error::Conflict(
                "sealed regression dispatch inputs are frozen",
            ));
        }
        if defects::claim_context(&tx, id)?.is_some() {
            return Err(Error::Conflict(
                "defect verification dispatch inputs are frozen",
            ));
        }
        if fix_impact::claim_context(&tx, id)?.is_some() {
            return Err(Error::Conflict("fix impact dispatch inputs are frozen"));
        }
        if !asset_catalog::catalog_manifest_usable(&tx, &task.project_id, &request.manifest.assets)?
        {
            return Err(Error::Conflict(
                "release contains an unavailable catalog asset",
            ));
        }
        let withdrawn = task.blocked_reason.as_deref() == Some("asset_withdrawn");
        if withdrawn && (planning_input.is_some() || plan::bound_formal_worker(&tx, id)?) {
            return Err(Error::Conflict(
                "the formal rule release is frozen; an asset change requires a new approval",
            ));
        }
        if task.status != "received" && !withdrawn {
            let current: (Option<String>, Option<String>) = tx.query_row(
                "SELECT expectation, manifest FROM tasks WHERE id = ?1",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            if (current.0.as_deref() != Some(released_expectation)
                && !(planning_input.is_some()
                    && current.0.as_deref() == Some(request.expectation.as_str())))
                || current.1.as_deref() != Some(manifest.as_str())
            {
                return Err(Error::Conflict("task already has a different release"));
            }
            return Ok(task);
        }
        if tx.query_row(
            "SELECT EXISTS (SELECT 1 FROM json_each(?1, '$.assets') asset
              JOIN asset_withdrawals w ON w.project_id = ?2
                AND w.asset_id = json_extract(asset.value, '$.id')
                AND w.version = json_extract(asset.value, '$.version')
                AND w.digest = json_extract(asset.value, '$.digest'))",
            params![manifest, task.project_id],
            |row| row.get::<_, bool>(0),
        )? {
            return Err(Error::Conflict(
                "release contains an asset withdrawn for this project",
            ));
        }
        tx.execute(
            "UPDATE tasks SET status = 'ready', blocked_reason = NULL, expectation = ?1, manifest = ?2
             WHERE id = ?3",
            params![released_expectation, manifest, id],
        )?;
        if let Some((version, basis)) = waiting_basis {
            tx.execute("INSERT INTO plan_item_wait_releases (task_id, plan_version, basis_reference, released_at)
                VALUES (?1, ?2, ?3, ?4) ON CONFLICT(task_id) DO NOTHING", params![id, version, basis, now])?;
            event(&tx, id, None, "planned_wait_released", now)?;
            actor.record(&tx, id, "planned_wait_released", now)?;
        } else {
            event(&tx, id, None, "released", now)?;
            actor.record(&tx, id, "release", now)?;
        }
        let task = get_task(&tx, id)?;
        tx.commit()?;
        Ok(task)
    }

    pub(crate) fn withdraw_asset(
        &mut self,
        asset: AssetRevision,
        now: i64,
    ) -> Result<(AssetWithdrawal, bool), Error> {
        if !valid_text(&asset.project_id, 128)
            || !valid_text(&asset.asset_id, 128)
            || !valid_text(&asset.version, 128)
            || !valid_digest(&asset.digest)
        {
            return Err(Error::BadRequest("invalid asset revision"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let identity = params![
            asset.project_id,
            asset.asset_id,
            asset.version,
            asset.digest
        ];
        let created = tx.execute(
            "INSERT INTO asset_withdrawals (project_id, asset_id, version, digest, withdrawn_at)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT DO NOTHING",
            params![
                asset.project_id,
                asset.asset_id,
                asset.version,
                asset.digest,
                now
            ],
        )? == 1;
        let withdrawn_at = if created {
            block_withdrawn_ready_tasks(&tx, now)?;
            now
        } else {
            tx.query_row(
                "SELECT withdrawn_at FROM asset_withdrawals
                 WHERE project_id = ?1 AND asset_id = ?2 AND version = ?3 AND digest = ?4",
                identity,
                |row| row.get(0),
            )?
        };
        tx.commit()?;
        Ok((
            AssetWithdrawal {
                asset,
                withdrawn_at,
            },
            created,
        ))
    }

    pub(crate) fn expire_leases(&mut self, now: i64) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        inspector::enqueue_expired_stops(&tx, now)?;
        tx.execute(
            "INSERT INTO events (task_id, attempt_id, kind, at)
             SELECT task_id, id, CASE WHEN status = 'running' THEN 'stop_pending' ELSE 'lease_expired' END, ?1
             FROM attempts WHERE status IN ('claimed', 'loaded', 'running') AND lease_expires_at <= ?1",
            [now],
        )?;
        let affected_tasks = tx.execute(
            "UPDATE tasks SET status = CASE WHEN status = 'running' THEN 'stop_pending' ELSE 'ready' END
             WHERE id IN (SELECT task_id FROM attempts
                          WHERE status IN ('claimed', 'loaded', 'running') AND lease_expires_at <= ?1)",
            [now],
        )?;
        tx.execute(
            "UPDATE attempts SET status = CASE WHEN status = 'running' THEN 'stop_pending' ELSE 'expired' END
             WHERE status IN ('claimed', 'loaded', 'running') AND lease_expires_at <= ?1",
            [now],
        )?;
        if affected_tasks != 0 {
            block_withdrawn_ready_tasks(&tx, now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn claim(
        &mut self,
        request: ClaimRequest,
        now: i64,
        principal: &crate::runner_auth::RunnerPrincipal,
    ) -> Result<Option<Claim>, Error> {
        if !valid_text(&request.runner_id, 128) {
            return Err(Error::BadRequest("invalid runner id"));
        }
        if request
            .manifest_envelope_version
            .is_some_and(|version| version != crate::manifest_contract::VERSION)
        {
            return Err(Error::BadRequest(
                "unsupported issued manifest envelope version",
            ));
        }
        let unique: HashSet<_> = request.role_ids.iter().collect();
        if unique.is_empty() || unique.len() != request.role_ids.len() {
            return Err(Error::BadRequest(
                "runner roles must be nonempty and unique",
            ));
        }
        let binding = principal.binding();
        if let Some(binding) = binding {
            self.require_runner_valid(binding, now)?;
        }
        let enrolled_scope = binding.and_then(|binding|binding.enrolled_scope());
        if let Some(binding)=binding.filter(|binding|binding.enrolled_scope().is_some()) {
            self.require_enrolled_production_ready(binding.runner_id(),now)?;
        }
        if enrolled_scope.is_none() {
            let enrolled:bool=self.db.query_row("SELECT EXISTS(SELECT 1 FROM execution_nodes WHERE id=?1)",
                [&request.runner_id],|row|row.get(0))?;
            if enrolled {return Err(Error::Forbidden("enrolled node requires its current Runner credential"));}
        }
        let projects = principal
            .claim_projects(&request)?
            .map(serde_json::to_string)
            .transpose()?;
        // Self-reported capabilities filter assignment only within the credential binding.
        let roles = serde_json::to_string(&request.role_ids)?;
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if release_paused(&tx)? {return Ok(None)}
        if let Some(binding)=binding.filter(|_|enrolled_scope.is_some()) {
            project_execution_nodes::record_poll(
                &tx,&request.runner_id,binding.token_sha256(),&request,now,
            )?;
        }
        use project_execution_nodes::Selection;
        let selected = {
            let mut statement=tx.prepare(
                "SELECT id, project_id, objective, expectation, manifest, role_id,s.workspace_id,s.delivery_project_id FROM tasks
             LEFT JOIN task_scopes s ON s.task_id=tasks.id
             WHERE status = 'ready' AND role_id IN (SELECT value FROM json_each(?1))
               AND NOT EXISTS (SELECT 1 FROM task_lifecycle_holds h WHERE h.task_id=tasks.id)
               AND (?2 IS NULL OR project_id IN (SELECT value FROM json_each(?2)) OR (?8 IS NOT NULL AND project_id IS NULL))
               AND (?8 IS NOT NULL OR NOT EXISTS(SELECT 1 FROM master_case_activity_workers f WHERE f.task_id=tasks.id))
               AND (?8 IS NULL OR EXISTS (SELECT 1 FROM task_scopes e WHERE e.task_id=tasks.id
                      AND e.workspace_id=?8 AND ((tasks.project_id IS NULL AND e.delivery_project_id IS NULL AND EXISTS(
                        SELECT 1 FROM execution_nodes n WHERE n.id=?9 AND n.workspace_id=e.workspace_id AND n.registration_scope='workspace' AND n.state='active'))
                        OR EXISTS(SELECT 1 FROM enrolled_project_scopes ep
                        WHERE ep.node_id=?9 AND ep.workspace_id=e.workspace_id AND ep.project_id=e.delivery_project_id
                          AND ep.legacy_project_id=tasks.project_id))))
               AND (project_id IS NOT NULL OR role_id <> 'test-leader')
               AND (project_id IS NOT NULL OR (?7 AND (?2 IS NULL OR ?8 IS NOT NULL) AND EXISTS
                 (SELECT 1 FROM task_scopes s JOIN workspaces w ON w.id=s.workspace_id AND w.status='active'
                  JOIN workspace_task_baselines b ON b.task_id=s.task_id AND b.scope_version=s.scope_version
                  WHERE s.task_id=tasks.id AND b.workspace_id=s.workspace_id AND b.project_id IS s.delivery_project_id AND (s.delivery_project_id IS NULL OR EXISTS
                    (SELECT 1 FROM workspace_projects p WHERE p.workspace_id=s.workspace_id
                     AND p.id=s.delivery_project_id AND p.status='active')))))
               AND NOT EXISTS (SELECT 1 FROM workspace_scope_transfers tr WHERE tr.task_id=tasks.id AND tr.completed_at IS NULL)
               AND (?3 OR NOT EXISTS (SELECT 1 FROM defect_builds WHERE verification_task_id = tasks.id))
               AND (?4 OR NOT EXISTS (SELECT 1 FROM fixture_tool_scopes WHERE task_id = tasks.id))
               AND (?5 OR NOT EXISTS (SELECT 1 FROM seal_regression_members WHERE verification_task_id = tasks.id))
               AND (?6 OR NOT EXISTS (SELECT 1 FROM fix_impact_cases WHERE task_id = tasks.id))
               AND NOT EXISTS (SELECT 1 FROM seal_regression_disabled_tasks s WHERE s.task_id = tasks.id)
               AND NOT EXISTS (SELECT 1 FROM repeat_dispatch_blocks b WHERE b.task_id = tasks.id)
               AND id NOT IN (SELECT id FROM tasks_with_withdrawn_assets WHERE id = tasks.id)
               AND id NOT IN (SELECT id FROM tasks_with_unavailable_catalog_assets WHERE id = tasks.id)
             ORDER BY id",
            )?;
            let mut rows=statement.query(
                params![roles, projects, request.defect_verification, request.manifest_envelope_version.is_some(),
                    request.seal_verification, request.impact_verification, self.workspace_direct_enabled,
                    enrolled_scope.map(|s|s.0),&request.runner_id],
            )?;
            let mut selected=None;
            while let Some(row)=rows.next()? {
                let task_id:i64=row.get(0)?;
                if !shared_case_actions::export_authorized(&tx,task_id,now)? {continue;}
                let workspace:Option<String>=row.get(6)?;
                let project:Option<String>=row.get(7)?;
                let choice=project_execution_nodes::select(&tx,task_id,workspace.as_deref(),project.as_deref(),
                    enrolled_scope.is_some(),&request.runner_id,now)?;
                if matches!(choice,Selection::Wait) {continue;}
                selected=Some((task_id,row.get::<_,Option<String>>(1)?.unwrap_or_default(),row.get(2)?,
                    row.get(3)?,row.get::<_,String>(4)?,row.get::<_,String>(5)?,choice));
                break;
            }
            selected
        };
        let Some((task_id, project_id, objective, expectation, manifest, role_id, selection)) = selected else {
            tx.commit()?;
            return Ok(None);
        };
        let expectation = if role_id == RoleId::Leader.as_str() {
            plan::claim_input(&tx, task_id, expectation)?
        } else {
            expectation
        };
        let master_worker = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM master_planning_worker_tasks WHERE task_id=?1)
                OR EXISTS(SELECT 1 FROM master_case_activity_workers WHERE task_id=?1)",
            [task_id], |r| r.get::<_,bool>(0),
        )?;
        let workspace_execution = if project_id.is_empty() || master_worker {
            let encoded: String = tx.query_row(
                "SELECT json_object('workspace_id',b.workspace_id,'project_id',b.project_id,
                 'scope_version',b.scope_version,'target_build',b.target_build,'target_environment',b.target_environment,
                 'policy_version',b.policy_version) FROM workspace_task_baselines b
                 JOIN task_scopes s ON s.task_id=b.task_id AND s.scope_version=b.scope_version WHERE b.task_id=?1",
                [task_id],|r|r.get(0),
            )?;
            Some(serde_json::from_str(&encoded)?)
        } else {
            None
        };
        let frozen_manifest: crate::model::Manifest = serde_json::from_str(&manifest)?;
        let review_source = review::claim_source(&tx, task_id)?;
        let repeat_context = repeat::issued_context(&tx, task_id)?;
        let defect_context = defects::claim_context(&tx, task_id)?;
        let seal_context = seal_regression::claim_context(&tx, task_id)?;
        let impact_context = fix_impact::claim_context(&tx, task_id)?;
        let tool_scope = tool_broker::issued_scope(&tx, task_id)?;
        let generation = tx.query_row(
            "SELECT coalesce(max(generation), 0) + 1 FROM attempts WHERE task_id = ?1",
            [task_id],
            |row| row.get(0),
        )?;
        let credential_expires_at = binding.and_then(|binding| binding.expires_at());
        let lease_expires_at = credential_expires_at.map_or(now + LEASE_SECONDS, |expires_at| {
            expires_at.min(now + LEASE_SECONDS)
        });
        tx.execute(
            "INSERT INTO attempts (task_id, runner_id, generation, lease_expires_at, status, manifest, role_id,
                                   runner_token_sha256, runner_credential_expires_at)
             VALUES (?1, ?2, ?3, ?4, 'claimed', ?5, ?6, ?7, ?8)",
            params![task_id, request.runner_id, generation, lease_expires_at, manifest, role_id,
                binding.map(|binding| binding.token_sha256()), credential_expires_at],
        )?;
        let attempt_id = tx.last_insert_rowid();
        if let Selection::Configured(version,reason)=selection {
            tx.execute("INSERT INTO project_execution_node_attempts VALUES(?1,?2,?3)",
                params![attempt_id,version,reason])?;
        }
        if let Some(binding) = binding {
            task_agent_assignment::snapshot(&tx,binding,task_agent_assignment::Assignment {
                task:task_id,source:"attempt",source_id:attempt_id,generation,role:&role_id,
            })?;
        }
        let runtime_order_resources = if role_id=="test-worker" && binding.is_some() {
            runtime_authorization::capture_worker(&tx,task_id,attempt_id,generation,&request.runner_id,now)?
        } else {Vec::new()};
        let runtime_fixture_tool=if role_id=="test-worker" && binding.is_some() && tool_scope.is_some(){
            runtime_fixture::capture(&tx,task_id,attempt_id,generation,&request.runner_id)?
        }else{false};
        let envelope = if request.manifest_envelope_version.is_some() {
            let issued = crate::manifest_contract::Envelope::issue(
                &project_id,
                task_id,
                attempt_id,
                &role_id,
                generation,
                &frozen_manifest.digest,
            )?;
            tx.execute(
                "UPDATE attempts SET manifest_envelope = ?1 WHERE id = ?2",
                params![serde_json::to_string(&issued)?, attempt_id],
            )?;
            Some(issued)
        } else {
            None
        };
        set_task_status(&tx, task_id, "claimed")?;
        event(&tx, task_id, Some(attempt_id), "claimed", now)?;
        tx.commit()?;
        Ok(Some(Claim {
            task_id,
            workspace_execution,
            project_id,
            objective,
            expectation,
            attempt_id,
            generation,
            lease_expires_at,
            role_id: role_id.clone(),
            manifest: IssuedManifest {
                assets_manifest: frozen_manifest,
                role_id,
                envelope,
            },
            review_source,
            repeat_context,
            defect_context,
            seal_context,
            impact_context,
            tool_scope,
            runtime_order_resources,
            runtime_fixture_tool,
        }))
    }

    pub(crate) fn renew(&mut self, id: i64, fence: Fence, now: i64) -> Result<i64, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &fence)?;
        require_active(&attempt, now, &["claimed", "loaded", "running"])?;
        if context_superseded(&tx,attempt.task_id)? {
            transition(&tx,id,attempt.task_id,"blocked",now)?;
            tx.execute("UPDATE tasks SET blocked_reason='活动依据已更新，本轮停止，原有操作待核对' WHERE id=?",[attempt.task_id])?;
            event(&tx,attempt.task_id,Some(id),"shared_context_superseded",now)?;
            tx.commit()?;
            return Err(Error::Conflict("activity context superseded"));
        }
        if attempt.status == "running" {
            enrolled_inspector::require_enrolled_attempt_admission(&tx,id,now)?;
        }
        let credential_expires_at: Option<i64> = tx.query_row(
            "SELECT runner_credential_expires_at FROM attempts WHERE id = ?1",
            [id],
            |row| row.get(0),
        )?;
        let extended = attempt.lease_expires_at.max(now + LEASE_SECONDS);
        let expires = credential_expires_at.map_or(extended, |cap| cap.min(extended));
        tx.execute(
            "UPDATE attempts SET lease_expires_at = ?1 WHERE id = ?2",
            params![expires, id],
        )?;
        tx.commit()?;
        Ok(expires)
    }

    pub(crate) fn loaded(&mut self, id: i64, report: Loaded, now: i64) -> Result<(), Error> {
        if report
            .workspace_id
            .as_deref()
            .is_some_and(|id| !valid_workspace_id(id))
        {
            return Err(Error::BadRequest("invalid workspace id"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &report.fence)?;
        shared_case_actions::require_export_authority(&tx,attempt.task_id,now)?;
        require_active(&attempt, now, &["claimed", "loaded", "running"])?;
        if context_superseded(&tx,attempt.task_id)? {
            transition(&tx,id,attempt.task_id,"blocked",now)?;
            tx.execute("UPDATE tasks SET blocked_reason='活动依据已更新，本轮停止，原有操作待核对' WHERE id=?",[attempt.task_id])?;
            event(&tx,attempt.task_id,Some(id),"shared_context_superseded",now)?;
            tx.commit()?;
            return Err(Error::Conflict("activity context superseded"));
        }
        let (serialized, workspace_id, role_id, recorded_provenance, envelope): (String, Option<String>, String, String, Option<String>) = tx.query_row(
            "SELECT manifest, workspace_id, role_id, load_provenance, manifest_envelope FROM attempts WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )?;
        let manifest: crate::model::Manifest = serde_json::from_str(&serialized)?;
        if manifest.digest != report.manifest_digest || manifest.assets != report.assets {
            return Err(Error::Conflict(
                "loaded assets do not match the frozen manifest",
            ));
        }
        let envelope_matches = if let Some(envelope) = envelope {
            let envelope: crate::manifest_contract::Envelope = serde_json::from_str(&envelope)?;
            envelope.matches_receipt(
                report.manifest_id.as_deref(),
                report.manifest_envelope_digest.as_deref(),
            ) && report.workspace_id.is_some()
        } else {
            report.manifest_id.is_none() && report.manifest_envelope_digest.is_none()
        };
        if !envelope_matches {
            return Err(Error::Conflict(
                "receipt does not match the issued manifest envelope",
            ));
        }
        crate::role_assets::validate_loaded(
            &manifest.assets,
            &role_id,
            report.workspace_id.as_deref(),
            &report.load_provenance,
        )?;
        let provenance = serde_json::to_string(&report.load_provenance)?;
        if attempt.status == "claimed" {
            review::check_auditor_workspace(&tx, attempt.task_id, report.workspace_id.as_deref())?;
            asset_tasks::check_workspace(&tx, attempt.task_id, report.workspace_id.as_deref())?;
            if repeat::issued_context(&tx, attempt.task_id)?.is_some() {
                let new_workspace = report.workspace_id.as_deref().ok_or(Error::Conflict(
                    "repeat dispatch requires an independent workspace",
                ))?;
                if repeat::uses_source_workspace(&tx, attempt.task_id, new_workspace)? {
                    return Err(Error::Conflict(
                        "repeat dispatch cannot reuse its source workspace",
                    ));
                }
            }
            tx.execute(
                "UPDATE attempts SET loaded_assets = ?1, workspace_id = ?2, load_provenance = ?3 WHERE id = ?4",
                params![
                    serde_json::to_string(&report.assets)?,
                    report.workspace_id,
                    provenance,
                    id
                ],
            )?;
            transition(&tx, id, attempt.task_id, "loaded", now)?;
            if let Some(parent)=tx.query_row("SELECT w.task_id FROM master_case_activity_workers x JOIN master_planning_work w ON w.id=x.work_id JOIN tasks t ON t.id=x.task_id WHERE x.task_id=? AND CASE WHEN json_valid(t.expectation) THEN json_extract(t.expectation,'$.context_digest') IS NOT NULL ELSE 0 END",[attempt.task_id],|r|r.get::<_,i64>(0)).optional()? {
                event(&tx,parent,Some(id),"shared_context_loaded",now)?;
            }
        } else if (report.workspace_id.is_some() && report.workspace_id != workspace_id)
            || provenance != recorded_provenance
        {
            return Err(Error::Conflict("receipt does not match the recorded load"));
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn load_failed(
        &mut self,
        id: i64,
        report: LoadFailed,
        now: i64,
    ) -> Result<(), Error> {
        if !valid_text(&report.reason, 2_048) {
            return Err(Error::BadRequest("invalid load failure reason"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &report.fence)?;
        if attempt.status == "blocked" {
            let reason: String = tx.query_row(
                "SELECT load_failure FROM attempts WHERE id = ?1",
                [id],
                |r| r.get(0),
            )?;
            return if report.reason == reason {
                Ok(())
            } else {
                Err(Error::Conflict("load failure already recorded"))
            };
        }
        require_active(&attempt, now, &["claimed"])?;
        tx.execute(
            "UPDATE attempts SET load_failure = ?1 WHERE id = ?2",
            params![report.reason, id],
        )?;
        transition(&tx, id, attempt.task_id, "blocked", now)?;
        let parent:Option<i64>=tx.query_row("SELECT w.task_id FROM master_case_activity_workers x
            JOIN master_planning_work w ON w.id=x.work_id AND w.state='ready'
            JOIN tasks t ON t.id=x.task_id AND json_valid(t.expectation)
            WHERE x.task_id=? AND CASE WHEN json_valid(t.expectation) THEN json_extract(t.expectation,'$.kind')='agent-exec-v1' ELSE 0 END
            AND NOT EXISTS(SELECT 1 FROM master_case_completions WHERE task_id=w.task_id)",
            [attempt.task_id],|r|r.get(0)).optional()?;
        if let Some(parent)=parent {
            event(&tx,parent,Some(id),"worker_load_blocked",now)?;
            runtime_assist::emit_load_diagnostic(&tx,parent,id,now)?;
            tx.execute("UPDATE tasks SET status='blocked',blocked_reason=? WHERE id=? AND status='received'
                AND NOT EXISTS(SELECT 1 FROM master_case_activity_workers x JOIN tasks child ON child.id=x.task_id
                JOIN master_planning_work w ON w.id=x.work_id WHERE w.task_id=? AND child.status IN ('received','ready','claimed','loaded','running','stop_pending'))",
                params![format!("Worker 尝试 {id} 装载失败，尚未执行，请核对执行契约及工具授权。"),parent,parent])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn start(&mut self, id: i64, fence: Fence, now: i64) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &fence)?;
        shared_case_actions::require_export_authority(&tx,attempt.task_id,now)?;
        task_lifecycle::ensure_dispatch(&tx,attempt.task_id)?;
        require_active(&attempt, now, &["loaded", "running"])?;
        if context_superseded(&tx,attempt.task_id)? {
            transition(&tx,id,attempt.task_id,"blocked",now)?;
            tx.execute("UPDATE tasks SET blocked_reason='活动依据已更新，本轮停止，原有操作待核对' WHERE id=?",[attempt.task_id])?;
            event(&tx,attempt.task_id,Some(id),"shared_context_superseded",now)?;
            tx.commit()?;
            return Err(Error::Conflict("activity context superseded"));
        }
        if attempt.status == "loaded" {
            enrolled_inspector::require_enrolled_attempt_admission(&tx,id,now)?;
            repeat::require_dispatchable(&tx, attempt.task_id)?;
            seal_regression::require_dispatchable(&tx, attempt.task_id)?;
            transition(&tx, id, attempt.task_id, "running", now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn checkpoint(
        &mut self,
        id: i64,
        report: Checkpoint,
        now: i64,
    ) -> Result<(), Error> {
        let checkpoint = serde_json::to_string(&report.checkpoint)?;
        if checkpoint.len() > 32_768 {
            return Err(Error::BadRequest("checkpoint exceeds size limit"));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &report.fence)?;
        shared_case_actions::require_export_authority(&tx,attempt.task_id,now)?;
        require_active(&attempt, now, &["running"])?;
        if tx.execute(
            "UPDATE attempts SET checkpoint = ?1 WHERE id = ?2 AND checkpoint IS NOT ?1",
            params![checkpoint, id],
        )? == 1
        {
            event(&tx, attempt.task_id, Some(id), "checkpoint", now)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn upload_evidence(
        &mut self,
        id: i64,
        report: EvidenceUpload,
        now: i64,
    ) -> Result<(), Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &report.fence)?;
        shared_case_actions::require_export_authority(&tx,attempt.task_id,now)?;
        let late = matches!(attempt.status.as_str(),"stop_pending"|"stopped")
            && task_lifecycle::worker_was_controlled(&tx,attempt.task_id,id)?;
        if !late { require_active(&attempt, now, &["running"])?; }
        evidence::validate_content(&report.content, &report.digest)?;
        let bytes = report.content.as_bytes();
        // A file published before a failed commit stays invisible to submission until a valid retry registers it.
        evidence::publish(&self.evidence_dir, id, &report.digest, bytes)?;
        let uploaded_at = crate::unix_seconds()?;
        if !late { require_active(&attempt, uploaded_at, &["running"])?; }
        tx.execute(
            "INSERT INTO evidence_uploads (attempt_id, digest, size_bytes, uploaded_at)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT (attempt_id, digest) DO NOTHING",
            params![id, report.digest, bytes.len() as i64, uploaded_at],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub(crate) fn submit(&mut self, id: i64, report: Submission, now: i64) -> Result<Task, Error> {
        if report.evidence.len() > 16
            || (report.outcome != Outcome::Inconclusive && report.evidence.is_empty())
        {
            return Err(Error::BadRequest(
                "invalid evidence count for the given outcome",
            ));
        }
        let evidence = serde_json::to_string(&report.evidence)?;
        let outcome = report.outcome.as_str();
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let attempt = fenced_attempt(&tx, id, &report.fence)?;
        shared_case_actions::require_export_authority(&tx,attempt.task_id,now)?;
        if attempt.status == "submitted" {
            if attempt.outcome.as_deref() != Some(outcome)
                || attempt.evidence.as_deref() != Some(evidence.as_str())
            {
                return Err(Error::Conflict("attempt has a different submission"));
            }
            return get_task(&tx, attempt.task_id);
        }
        let late = matches!(attempt.status.as_str(),"stop_pending"|"stopped")
            && task_lifecycle::worker_was_controlled(&tx,attempt.task_id,id)?;
        if !late {
            require_active(&attempt, now, &["running"])?;
        if context_superseded(&tx,attempt.task_id)? {
            transition(&tx,id,attempt.task_id,"blocked",now)?;
            tx.execute("UPDATE tasks SET blocked_reason='活动依据已更新，本轮停止，原有操作待核对' WHERE id=?",[attempt.task_id])?;
            event(&tx,attempt.task_id,Some(id),"shared_context_superseded",now)?;
            tx.commit()?;
            return Err(Error::Conflict("activity context superseded"));
        }
            if report.outcome != Outcome::Inconclusive || !report.evidence.is_empty()
                || !master_auto_review::is_auditor(&tx,attempt.task_id)?
            {
                review::check_auditor_submission(&tx, attempt.task_id, &report.evidence)?;
            }
        }
        for item in &report.evidence {
            let size: i64 = tx
                .query_row(
                    "SELECT size_bytes FROM evidence_uploads WHERE attempt_id = ?1 AND digest = ?2",
                    params![id, item.digest],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or(Error::BadRequest(
                    "evidence was not uploaded for this attempt",
                ))?;
            let size = usize::try_from(size)
                .map_err(|_| Error::Internal("invalid evidence size".into()))?;
            evidence::verify(&self.evidence_dir, id, item, size)?;
        }
        let now = crate::unix_seconds()?;
        if late {
            task_lifecycle::record_worker_late(&tx,attempt.task_id,id,outcome,&evidence,now)?;
            tx.commit()?;
            // A successful terminal response would cause old Runners to discard their independent exit proof.
            return Err(Error::Conflict("旧执行结果已保留，当前任务未推进"));
        }
        require_active(&attempt, now, &["running"])?;
        tx.execute(
            "UPDATE attempts SET evidence = ?1, outcome = ?2 WHERE id = ?3",
            params![evidence, outcome, id],
        )?;
        tx.execute(
            "UPDATE tasks SET outcome = ?1 WHERE id = ?2",
            params![outcome, attempt.task_id],
        )?;
        transition(&tx, id, attempt.task_id, "submitted", now)?;
        plan::capture_automatic_proposal(
            &tx,
            &self.evidence_dir,
            attempt.task_id,
            id,
            &report.evidence,
            now,
        )?;
        asset_tasks::capture_candidate(
            &tx,
            &self.evidence_dir,
            attempt.task_id,
            id,
            outcome,
            &report.evidence,
            now,
        )?;
        defects::capture_verification(
            &tx,
            &self.evidence_dir,
            attempt.task_id,
            id,
            outcome,
            &report.evidence,
            now,
        )?;
        seal_regression::capture_result(
            &tx,
            &self.evidence_dir,
            attempt.task_id,
            id,
            outcome,
            &report.evidence,
            now,
        )?;
        fix_impact::capture_result(
            &tx,
            &self.evidence_dir,
            attempt.task_id,
            id,
            outcome,
            &report.evidence,
            now,
        )?;
        master_auto_review::on_submission(&tx,&self.evidence_dir,attempt.task_id,id,now)?;
        master_case_planning::settle(&tx,&self.evidence_dir,attempt.task_id,now)?;
        let task = get_task(&tx, attempt.task_id)?;
        tx.commit()?;
        Ok(task)
    }

    pub(crate) fn revoke(&mut self, task: i64, request: Revoke, now: i64) -> Result<Task, Error> {
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current = get_task(&tx, task)?;
        let attempt = tx
            .query_row(
                "SELECT status FROM attempts WHERE id = ?1 AND task_id = ?2",
                params![request.attempt_id, task],
                |row| row.get::<_, String>(0),
            )
            .optional()?;
        match attempt.as_deref() {
            Some("claimed" | "loaded" | "running") => {
                transition(&tx, request.attempt_id, task, "stop_pending", now)?;
                inspector::enqueue_stop(&tx, request.attempt_id, now)?;
            }
            Some("stop_pending") => return Ok(current),
            _ => {
                return Err(Error::Conflict(
                    "specified attempt has no active execution authority to revoke",
                ));
            }
        }
        let task = get_task(&tx, task)?;
        tx.commit()?;
        Ok(task)
    }

    pub(crate) fn requeue(&mut self, task: i64, report: Requeue, now: i64) -> Result<Task, Error> {
        if !report.side_effects_confirmed || !valid_text(&report.reconciliation_reference, 2_048) {
            return Err(Error::BadRequest(
                "requeue requires a positive external-effect check and its reference",
            ));
        }
        let tx = self
            .db
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        if get_task(&tx, task)?.status != "stopped" {
            return Err(Error::Conflict(
                "task must have a confirmed stop before requeue",
            ));
        }
        if work_control::is_controlled(&tx, task)? {
            return Err(Error::Conflict("task requires a scoped execution handback"));
        }
        work_control::ensure_reconciled(&tx, task)?;
        let latest: i64 = tx.query_row(
            "SELECT id FROM attempts WHERE task_id = ?1 ORDER BY generation DESC LIMIT 1",
            [task],
            |row| row.get(0),
        )?;
        if latest != report.attempt_id {
            return Err(Error::Conflict(
                "reconciliation was not for the latest stopped attempt",
            ));
        }
        tx.execute(
            "UPDATE attempts SET reconciliation_reference = ?1 WHERE id = ?2",
            params![report.reconciliation_reference, latest],
        )?;
        event(
            &tx,
            task,
            Some(latest),
            "requeued_after_reconciliation",
            now,
        )?;
        set_task_status(&tx, task, "ready")?;
        block_withdrawn_ready_tasks(&tx, now)?;
        let task = get_task(&tx, task)?;
        tx.commit()?;
        Ok(task)
    }
}

fn valid_text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.len() <= max && !value.contains('\0')
}

fn valid_workspace_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
}

fn valid_asset(asset: &Asset) -> bool {
    valid_text(&asset.id, 128) && valid_text(&asset.version, 128) && valid_digest(&asset.digest)
}

fn read_task(row: &Row<'_>) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        project_id: row.get::<_, Option<String>>(1)?.unwrap_or_default(),
        objective: row.get(2)?,
        status: row.get(3)?,
        created_at: row.get(4)?,
        outcome: row.get(5)?,
        blocked_reason: row.get(6)?,
        role_id: row.get(7)?,
    })
}

fn get_task(db: &Connection, id: i64) -> Result<Task, Error> {
    db.query_row(
        "SELECT id, project_id, objective, status, created_at, outcome, blocked_reason, role_id FROM tasks WHERE id = ?1",
        [id],
        read_task,
    )
    .optional()?
    .ok_or(Error::NotFound)
}

fn event(
    tx: &Transaction<'_>,
    task: i64,
    attempt: Option<i64>,
    kind: &str,
    now: i64,
) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO events (task_id, attempt_id, kind, at) VALUES (?1, ?2, ?3, ?4)",
        params![task, attempt, kind, now],
    )?;
    if matches!(kind, "received" | "submitted") {
        tx.execute(
            "INSERT INTO outbox (id) SELECT ?1 WHERE NOT EXISTS
             (SELECT 1 FROM reviews WHERE auditor_task_id = ?2 OR rework_task_id = ?2)
             AND NOT EXISTS (SELECT 1 FROM tasks WHERE id = ?2 AND source IN (?3, ?4))",
            params![
                tx.last_insert_rowid(),
                task,
                repeat::INTERNAL_SOURCE,
                plan::INTERNAL_SOURCE
            ],
        )?;
    }
    Ok(())
}

fn set_task_status(tx: &Transaction<'_>, task: i64, status: &str) -> Result<(), Error> {
    tx.execute(
        "UPDATE tasks SET status = ?1 WHERE id = ?2",
        params![status, task],
    )?;
    Ok(())
}

fn block_withdrawn_ready_tasks(tx: &Transaction<'_>, now: i64) -> Result<(), Error> {
    tx.execute(
        "INSERT INTO events (task_id, kind, at)
         SELECT t.id, 'blocked_asset_withdrawn', ?1 FROM tasks t
         WHERE t.status = 'ready' AND (
            EXISTS (SELECT 1 FROM tasks_with_withdrawn_assets w WHERE w.id = t.id)
            OR EXISTS (SELECT 1 FROM tasks_with_unavailable_catalog_assets c WHERE c.id = t.id))",
        [now],
    )?;
    tx.execute(
        "UPDATE tasks SET status = 'blocked', blocked_reason = 'asset_withdrawn'
         WHERE status = 'ready' AND (
            EXISTS (SELECT 1 FROM tasks_with_withdrawn_assets w WHERE w.id = tasks.id)
            OR EXISTS (SELECT 1 FROM tasks_with_unavailable_catalog_assets c WHERE c.id = tasks.id))",
        [],
    )?;
    Ok(())
}

fn transition(
    tx: &Transaction<'_>,
    id: i64,
    task: i64,
    status: &str,
    now: i64,
) -> Result<(), Error> {
    tx.execute(
        "UPDATE attempts SET status = ?1 WHERE id = ?2",
        params![status, id],
    )?;
    set_task_status(tx, task, status)?;
    event(tx, task, Some(id), status, now)
}

// Compare only revisions of the same execution stream, never an unrelated activity.
fn context_superseded(tx:&Transaction<'_>,task:i64)->Result<bool,Error>{
    Ok(tx.query_row("SELECT EXISTS(SELECT 1 FROM master_case_activity_workers old
      JOIN tasks prev ON prev.id=old.task_id JOIN master_case_activity_workers newer ON newer.work_id=old.work_id
      JOIN tasks next ON next.id=newer.task_id
      WHERE old.task_id=? AND newer.task_id>old.task_id AND CASE WHEN json_valid(prev.expectation) AND json_valid(next.expectation)
        THEN json_extract(prev.expectation,'$.shared_context.scope')=json_extract(next.expectation,'$.shared_context.scope')
        AND json_extract(prev.expectation,'$.shared_context.revision')<json_extract(next.expectation,'$.shared_context.revision')
        ELSE 0 END)",[task],|r|r.get(0))?)
}

fn fenced_attempt(tx: &Transaction<'_>, id: i64, fence: &Fence) -> Result<Attempt, Error> {
    let row = tx
        .query_row(
            "SELECT task_id, status, lease_expires_at, outcome, evidence, runner_id, generation, role_id
         FROM attempts WHERE id = ?1",
            [id],
            |row| {
                Ok((
                    Attempt {
                        task_id: row.get(0)?,
                        status: row.get(1)?,
                        lease_expires_at: row.get(2)?,
                        outcome: row.get(3)?,
                        evidence: row.get(4)?,
                    },
                    row.get::<_, String>(5)?,
                    row.get::<_, i64>(6)?,
                    row.get::<_, String>(7)?,
                ))
            },
        )
        .optional()?
        .ok_or(Error::NotFound)?;
    if row.1 != fence.runner_id
        || row.2 != fence.generation
        || fence.role_id.is_some_and(|role| role.as_str() != row.3)
    {
        return Err(Error::Conflict(
            "execution authority does not match this attempt",
        ));
    }
    Ok(row.0)
}

fn require_active(attempt: &Attempt, now: i64, statuses: &[&str]) -> Result<(), Error> {
    if attempt.lease_expires_at <= now || !statuses.contains(&attempt.status.as_str()) {
        return Err(Error::Conflict(
            "attempt is expired or has an incompatible state",
        ));
    }
    Ok(())
}


fn public_id(db:&rusqlite::Connection,kind:&str,id:i64)->rusqlite::Result<String>{
    db.query_row("SELECT public_id FROM master_public_ids WHERE kind=?1 AND local_id=?2",rusqlite::params![kind,id],|r|r.get(0))
}

fn release_paused(db:&rusqlite::Connection)->Result<bool,Error>{
    if !db.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='table' AND name='release_gate')",[],|r|r.get::<_,bool>(0))?{return Ok(false)}
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM release_gate WHERE operation IS NOT NULL)",[],|r|r.get(0))?)
}
