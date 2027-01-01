//! `update --from-local` run by a NEW engine against an INSTALLED plugin that is older than it (a release that adds a settings key).
//!
//! The install routine reads the tree it installs (T-355), but the new engine used to meet the installed plugin's defaults first and
//! stop with `missing_key` (exit 70) before the role gate or the install ran. The call now starts on the installed plugin read as the
//! older release it is, and the tree's settings exist only inside the install (#1282): the role gate, the Primary proof and the
//! owner-force grant check read the INSTALLED plugin alone, so a tree a caller names never changes who counts as owner or Primary.
//! Every run uses its own scratch HOME, state directory and plugin roots (never the real ones, never a live engine).
use super::deploy_defaults_gate::{Lab, drop_keys_everywhere, lab};
use std::path::{Path, PathBuf};

const BIN: &str = env!("CARGO_BIN_EXE_ah-engine");

/// The key the previous release did not have (the one the real deploy stopped on).
const NEW_KEY: (&str, &str) = ("cm_workers.toml", "cm.env_worker");

/// Every setting this release adds on top of the previous one (the keys a plugin of the previous release lacks).
const ADDED: [(&str, &str); 19] = [
    ("engine.toml", "updater.fetch_exit_http"),
    ("engine.toml", "updater.fetch_exit_offline"),
    ("engine.toml", "updater.fetch_exit_usage"),
    ("engine.toml", "updater.list_max_pages"),
    ("engine.toml", "updater.rate_limit_core_path"),
    ("engine.toml", "updater.rate_limit_remaining_field"),
    ("engine.toml", "updater.rate_limit_reset_field"),
    ("engine.toml", "updater.rate_limit_url"),
    ("engine.toml", "updater.releases_page_param"),
    ("engine.toml", "updater.require_attestation"),
    ("engine.toml", "updater.wget_cmd_limited"),
    ("messages.toml", "msg.updater_attest_required"),
    ("messages.toml", "msg.updater_attest_unchecked_no_gh"),
    ("messages.toml", "msg.updater_attest_unchecked_not_logged_in"),
    ("messages.toml", "msg.updater_offline"),
    ("messages.toml", "msg.updater_rate_limit_reset"),
    ("messages.toml", "msg.updater_rate_limited"),
    ("messages.toml", "msg.role_gate_installed_unreadable"),
    NEW_KEY,
];

/// Every `[key]` table the checkout's defaults carry and the previous release's (the plugin 0.3.58 ships with) lack, by file: the keys a
/// plugin of that release does not have when a 0.3.59 engine starts its update on it (T-386/T-387/T-389).
const ADDED_SINCE_PREV: [(&str, &str); 130] = [
    ("command.toml", "command.hostcmd_entry_msgs"),
    ("command.toml", "command.hostcmd_typed_local"),
    ("command.toml", "command.hostcmd_typed_on"),
    ("command.toml", "command.hostcmd_typed_server_flag"),
    ("command.toml", "command.hostcmd_typed_to"),
    ("command.toml", "command.hostcmd_typed_to_flag"),
    ("command.toml", "command.hostcmd_typed_word_re"),
    ("command.toml", "command.msg_hostcmd_typed_instead"),
    ("command.toml", "command.msg_hostcmd_typed_what"),
    ("command.toml", "command.msg_hostcmd_typed_why"),
    ("devswarm_act.toml", "devswarm_act.nag_close_order_text"),
    ("devswarm_act.toml", "devswarm_act.nag_hint_checkout"),
    ("devswarm_cli.toml", "devswarm_cli.act_unsafe_hidden"),
    ("github_rt.toml", "github_rt.finished_max"),
    ("harness.toml", "harness.err_retire_aside"),
    ("harness.toml", "harness.err_retire_big"),
    ("harness.toml", "harness.err_retire_changed"),
    ("harness.toml", "harness.err_retire_copy"),
    ("harness.toml", "harness.err_retire_detached"),
    ("harness.toml", "harness.err_retire_dirty"),
    ("harness.toml", "harness.err_retire_hidden"),
    ("harness.toml", "harness.err_retire_main"),
    ("harness.toml", "harness.err_retire_new"),
    ("harness.toml", "harness.err_retire_project"),
    ("harness.toml", "harness.err_retire_save"),
    ("harness.toml", "harness.err_retire_stash"),
    ("harness.toml", "harness.err_retire_sub_new"),
    ("harness.toml", "harness.err_retire_sub_unfinished"),
    ("harness.toml", "harness.err_retire_sub_unpushed"),
    ("harness.toml", "harness.err_retire_unfinished"),
    ("harness.toml", "harness.err_retire_unpushed"),
    ("harness.toml", "harness.err_retire_unread"),
    ("harness.toml", "harness.err_retire_unsaved"),
    ("harness.toml", "harness.err_retire_working"),
    ("harness.toml", "harness.retire_agent_state_field"),
    ("harness.toml", "harness.retire_agent_worktree_field"),
    ("harness.toml", "harness.retire_agents_arg"),
    ("harness.toml", "harness.retire_artifact_re"),
    ("harness.toml", "harness.retire_aside_left"),
    ("harness.toml", "harness.retire_busy_states"),
    ("harness.toml", "harness.retire_commit_actions"),
    ("harness.toml", "harness.retire_git_branch"),
    ("harness.toml", "harness.retire_git_branch_name"),
    ("harness.toml", "harness.retire_git_common"),
    ("harness.toml", "harness.retire_git_dir"),
    ("harness.toml", "harness.retire_git_dir_args"),
    ("harness.toml", "harness.retire_git_fetch"),
    ("harness.toml", "harness.retire_git_fetch_timeout_ms"),
    ("harness.toml", "harness.retire_git_hidden"),
    ("harness.toml", "harness.retire_git_in_default"),
    ("harness.toml", "harness.retire_git_latest_change"),
    ("harness.toml", "harness.retire_git_not"),
    ("harness.toml", "harness.retire_git_own_commit"),
    ("harness.toml", "harness.retire_git_reflog_only"),
    ("harness.toml", "harness.retire_git_refs"),
    ("harness.toml", "harness.retire_git_remotes"),
    ("harness.toml", "harness.retire_git_scrub"),
    ("harness.toml", "harness.retire_git_shallow"),
    ("harness.toml", "harness.retire_git_unpushed"),
    ("harness.toml", "harness.retire_hidden_tag"),
    ("harness.toml", "harness.retire_idle_states"),
    ("harness.toml", "harness.retire_kept_modules"),
    ("harness.toml", "harness.retire_lkg_version"),
    ("harness.toml", "harness.retire_merged_args"),
    ("harness.toml", "harness.retire_merged_bin"),
    ("harness.toml", "harness.retire_module_marks"),
    ("harness.toml", "harness.retire_modules_dir"),
    ("harness.toml", "harness.retire_name_max"),
    ("harness.toml", "harness.retire_name_more"),
    ("harness.toml", "harness.retire_private_re"),
    ("harness.toml", "harness.retire_save_aside"),
    ("harness.toml", "harness.retire_save_files"),
    ("harness.toml", "harness.retire_save_key_chars"),
    ("harness.toml", "harness.retire_save_max_bytes"),
    ("harness.toml", "harness.retire_save_max_files"),
    ("harness.toml", "harness.retire_save_name"),
    ("harness.toml", "harness.retire_saved"),
    ("harness.toml", "harness.retire_stash_ref"),
    ("harness.toml", "harness.retire_tracking_prefix"),
    ("harness.toml", "harness.retire_upgrade"),
    ("harness.toml", "harness.retire_via_default"),
    ("harness.toml", "harness.retire_via_pr"),
    ("harness.toml", "harness.retire_what_agents"),
    ("harness.toml", "harness.retire_what_cwd"),
    ("harness.toml", "harness.retire_what_git"),
    ("harness.toml", "harness.retire_what_identity"),
    ("harness.toml", "harness.retire_what_marker"),
    ("harness.toml", "harness.retire_what_merged"),
    ("harness.toml", "harness.retire_what_path"),
    ("harness.toml", "harness.retire_what_remote"),
    ("harness.toml", "harness.retire_what_row"),
    ("harness.toml", "harness.retire_what_save"),
    ("harness.toml", "harness.retire_what_tracker"),
    ("harness.toml", "job.workspace_orders"),
    ("harness.toml", "workspace.background"),
    ("harness.toml", "workspace.err_route"),
    ("harness.toml", "workspace.orders_ms"),
    ("harness.toml", "workspace.orders_no_primary"),
    ("harness.toml", "workspace.orders_op"),
    ("harness.toml", "workspace.orders_signal"),
    ("harness.toml", "workspace.orders_state_key_chars"),
    ("harness.toml", "workspace.orders_unclosable"),
    ("harness.toml", "workspace.orders_verb"),
    ("harness.toml", "workspace.selector_prefixes"),
    ("owner_force.toml", "owner_force.origin_db_ids"),
    ("workspace_reuse.toml", "workspace_reuse.allow_states"),
    ("workspace_reuse.toml", "workspace_reuse.answer_prefix"),
    ("workspace_reuse.toml", "workspace_reuse.body_flags"),
    ("workspace_reuse.toml", "workspace_reuse.chat_id_prefix"),
    ("workspace_reuse.toml", "workspace_reuse.empty_ok_sets"),
    ("workspace_reuse.toml", "workspace_reuse.exempt_flags"),
    ("workspace_reuse.toml", "workspace_reuse.finished_dir"),
    ("workspace_reuse.toml", "workspace_reuse.git_branch_prefix"),
    ("workspace_reuse.toml", "workspace_reuse.git_detached_name"),
    ("workspace_reuse.toml", "workspace_reuse.git_logs_dir"),
    ("workspace_reuse.toml", "workspace_reuse.gitmodules_file"),
    ("workspace_reuse.toml", "workspace_reuse.gitmodules_path_key"),
    ("workspace_reuse.toml", "workspace_reuse.non_target_values"),
    ("workspace_reuse.toml", "workspace_reuse.op_agent_list"),
    ("workspace_reuse.toml", "workspace_reuse.op_terminal_list"),
    ("workspace_reuse.toml", "workspace_reuse.op_timeout_ms"),
    ("workspace_reuse.toml", "workspace_reuse.path_flags"),
    ("workspace_reuse.toml", "workspace_reuse.positional_sets"),
    ("workspace_reuse.toml", "workspace_reuse.question_max_chars"),
    ("workspace_reuse.toml", "workspace_reuse.question_re"),
    ("workspace_reuse.toml", "workspace_reuse.subject_flags"),
    ("workspace_reuse.toml", "workspace_reuse.target_prefixes"),
    ("workspace_reuse.toml", "workspace_reuse.value_flags"),
    ("workspace_reuse.toml", "workspace_reuse.work_flags"),
    ("workspace_reuse.toml", "workspace_reuse.worktree_id_sep"),
];

/// The same list for a 0.3.60 engine on the plugin 0.3.59 ships with: its install aborted on `cm.session_flag`.
const ADDED_SINCE_0359: [(&str, &str); 202] = [
    ("account_usage.toml", "account_usage.account_field"),
    ("account_usage.toml", "account_usage.account_pointer"),
    ("account_usage.toml", "account_usage.epoch_ms_floor"),
    ("account_usage.toml", "account_usage.error_key"),
    ("account_usage.toml", "account_usage.job_every_ms"),
    ("account_usage.toml", "account_usage.ms_per_second"),
    ("account_usage.toml", "account_usage.msg_usage"),
    ("account_usage.toml", "account_usage.op"),
    ("account_usage.toml", "account_usage.out_pct_field"),
    ("account_usage.toml", "account_usage.out_resets_field"),
    ("account_usage.toml", "account_usage.out_source"),
    ("account_usage.toml", "account_usage.pct_key"),
    ("account_usage.toml", "account_usage.pct_max"),
    ("account_usage.toml", "account_usage.profile_re"),
    ("account_usage.toml", "account_usage.reason_error"),
    ("account_usage.toml", "account_usage.reason_missing"),
    ("account_usage.toml", "account_usage.reason_no_home"),
    ("account_usage.toml", "account_usage.reason_run"),
    ("account_usage.toml", "account_usage.reason_same"),
    ("account_usage.toml", "account_usage.reason_status"),
    ("account_usage.toml", "account_usage.reason_value"),
    ("account_usage.toml", "account_usage.reason_write"),
    ("account_usage.toml", "account_usage.resets_key"),
    ("account_usage.toml", "account_usage.status_key"),
    ("account_usage.toml", "account_usage.status_ok"),
    ("account_usage.toml", "account_usage.sub_run"),
    ("account_usage.toml", "account_usage.updated_key"),
    ("account_usage.toml", "account_usage.window_key"),
    ("account_usage.toml", "job.account_usage"),
    ("agent_tracker.toml", "agent_tracker.codex_wait"),
    ("agent_tracker.toml", "msg.codex_helper_wait"),
    ("agent_tracker.toml", "msg.codex_parent_wait"),
    ("auto_rotate.toml", "auto_rotate.codex_chat"),
    ("auto_rotate.toml", "auto_rotate.terminal_busy"),
    ("auto_rotate.toml", "auto_rotate.terminal_clear"),
    ("auto_rotate.toml", "auto_rotate.terminal_cursor"),
    ("auto_rotate.toml", "auto_rotate.terminal_exhausted"),
    ("auto_rotate.toml", "auto_rotate.terminal_live_source"),
    ("auto_rotate.toml", "auto_rotate.terminal_method"),
    ("auto_rotate.toml", "auto_rotate.terminal_notice"),
    ("auto_rotate.toml", "auto_rotate.terminal_prompt_re"),
    ("auto_rotate.toml", "auto_rotate.terminal_refused"),
    ("auto_rotate.toml", "auto_rotate.terminal_resume"),
    ("auto_rotate.toml", "auto_rotate.worker_monitors"),
    ("cm_proof.toml", "cm_proof.claude_entry_re"),
    ("cm_proof.toml", "cm_proof.session_flags"),
    ("cm_proof.toml", "cm_proof.terminal_env"),
    ("cm_proof.toml", "cm_proof.uuid_re"),
    ("cm_workers.toml", "cm.ack_timeout_ms"),
    ("cm_workers.toml", "cm.adapter"),
    ("cm_workers.toml", "cm.agents_verb"),
    ("cm_workers.toml", "cm.banner"),
    ("cm_workers.toml", "cm.banner_off"),
    ("cm_workers.toml", "cm.blocked_trust"),
    ("cm_workers.toml", "cm.check_summary"),
    ("cm_workers.toml", "cm.command"),
    ("cm_workers.toml", "cm.create_args"),
    ("cm_workers.toml", "cm.create_skew_ms"),
    ("cm_workers.toml", "cm.default_model"),
    ("cm_workers.toml", "cm.engine_timeout_ms"),
    ("cm_workers.toml", "cm.error_chars"),
    ("cm_workers.toml", "cm.flag_base"),
    ("cm_workers.toml", "cm.flag_code_mode"),
    ("cm_workers.toml", "cm.flag_json"),
    ("cm_workers.toml", "cm.flag_model"),
    ("cm_workers.toml", "cm.flag_name"),
    ("cm_workers.toml", "cm.flag_task_file"),
    ("cm_workers.toml", "cm.gate_agent_type"),
    ("cm_workers.toml", "cm.gate_argv"),
    ("cm_workers.toml", "cm.gate_tool"),
    ("cm_workers.toml", "cm.git_entry"),
    ("cm_workers.toml", "cm.host"),
    ("cm_workers.toml", "cm.id_re"),
    ("cm_workers.toml", "cm.identity_fields"),
    ("cm_workers.toml", "cm.mail_op"),
    ("cm_workers.toml", "cm.mail_subject"),
    ("cm_workers.toml", "cm.mail_type"),
    ("cm_workers.toml", "cm.max_workers"),
    ("cm_workers.toml", "cm.mesh_register_argv"),
    ("cm_workers.toml", "cm.mesh_send_argv"),
    ("cm_workers.toml", "cm.mode_off"),
    ("cm_workers.toml", "cm.mode_on"),
    ("cm_workers.toml", "cm.mode_unknown"),
    ("cm_workers.toml", "cm.msg_bad_word"),
    ("cm_workers.toml", "cm.msg_binding"),
    ("cm_workers.toml", "cm.msg_busy"),
    ("cm_workers.toml", "cm.msg_cap"),
    ("cm_workers.toml", "cm.msg_finished"),
    ("cm_workers.toml", "cm.msg_gate"),
    ("cm_workers.toml", "cm.msg_host_down"),
    ("cm_workers.toml", "cm.msg_host_error"),
    ("cm_workers.toml", "cm.msg_io"),
    ("cm_workers.toml", "cm.msg_left_behind"),
    ("cm_workers.toml", "cm.msg_mail_rerouted"),
    ("cm_workers.toml", "cm.msg_mailbox"),
    ("cm_workers.toml", "cm.msg_mesh"),
    ("cm_workers.toml", "cm.msg_mode_off"),
    ("cm_workers.toml", "cm.msg_needs_owner"),
    ("cm_workers.toml", "cm.msg_no_ack"),
    ("cm_workers.toml", "cm.msg_no_banner"),
    ("cm_workers.toml", "cm.msg_no_field"),
    ("cm_workers.toml", "cm.msg_no_identity"),
    ("cm_workers.toml", "cm.msg_no_nesting"),
    ("cm_workers.toml", "cm.msg_no_terminal"),
    ("cm_workers.toml", "cm.msg_not_a_worker"),
    ("cm_workers.toml", "cm.msg_not_in_host"),
    ("cm_workers.toml", "cm.msg_record_claimed"),
    ("cm_workers.toml", "cm.msg_record_exists"),
    ("cm_workers.toml", "cm.msg_record_missing"),
    ("cm_workers.toml", "cm.msg_record_not_created"),
    ("cm_workers.toml", "cm.msg_record_not_root"),
    ("cm_workers.toml", "cm.msg_record_primary"),
    ("cm_workers.toml", "cm.msg_restricted"),
    ("cm_workers.toml", "cm.msg_role"),
    ("cm_workers.toml", "cm.msg_spawn_usage"),
    ("cm_workers.toml", "cm.msg_started"),
    ("cm_workers.toml", "cm.msg_stop_request"),
    ("cm_workers.toml", "cm.msg_stop_usage"),
    ("cm_workers.toml", "cm.msg_stopped"),
    ("cm_workers.toml", "cm.msg_unconfirmed"),
    ("cm_workers.toml", "cm.msg_unknown_flag"),
    ("cm_workers.toml", "cm.msg_unread"),
    ("cm_workers.toml", "cm.msg_untrusted_root"),
    ("cm_workers.toml", "cm.msg_waiting_trust"),
    ("cm_workers.toml", "cm.name_prefix"),
    ("cm_workers.toml", "cm.order_prefix"),
    ("cm_workers.toml", "cm.path_selector"),
    ("cm_workers.toml", "cm.permission_mode_setting"),
    ("cm_workers.toml", "cm.poll_ms"),
    ("cm_workers.toml", "cm.reconcile_grace_ms"),
    ("cm_workers.toml", "cm.record_ttl_ms"),
    ("cm_workers.toml", "cm.reply_to_id"),
    ("cm_workers.toml", "cm.reply_to_primary"),
    ("cm_workers.toml", "cm.restricted_role"),
    ("cm_workers.toml", "cm.resume_timeout_ms"),
    ("cm_workers.toml", "cm.session_flag"),
    ("cm_workers.toml", "cm.spawn_lock"),
    ("cm_workers.toml", "cm.stage_awaiting_ack"),
    ("cm_workers.toml", "cm.stage_ready"),
    ("cm_workers.toml", "cm.stage_reserved"),
    ("cm_workers.toml", "cm.stage_terminal_created"),
    ("cm_workers.toml", "cm.stage_terminal_requested"),
    ("cm_workers.toml", "cm.start_timeout_ms"),
    ("cm_workers.toml", "cm.state_running"),
    ("cm_workers.toml", "cm.state_spawning"),
    ("cm_workers.toml", "cm.state_stopping"),
    ("cm_workers.toml", "cm.state_waiting_trust"),
    ("cm_workers.toml", "cm.status_true_fields"),
    ("cm_workers.toml", "cm.stop_confirm_ms"),
    ("cm_workers.toml", "cm.transition_lock_prefix"),
    ("cm_workers.toml", "cm.verb_spawn"),
    ("cm_workers.toml", "cm.verb_stop"),
    ("cm_workers.toml", "cm.word_re"),
    ("cm_workers.toml", "cm.worker_scrub_env"),
    ("cm_workers.toml", "cm.write_lock_prefix"),
    ("codex_handover.toml", "agent_nudge.helper_turn"),
    ("codex_handover.toml", "agent_nudge.rollout"),
    ("codex_handover.toml", "auto_rotate.codex_compact_markers"),
    ("codex_handover.toml", "auto_rotate.codex_stall_message"),
    ("codex_handover.toml", "auto_rotate.codex_stall_ms"),
    ("codex_handover.toml", "auto_rotate.codex_stall_prefix"),
    ("codex_handover.toml", "auto_rotate.codex_stall_signal"),
    ("codex_handover.toml", "auto_rotate.codex_told_prefix"),
    ("codex_handover.toml", "ctxbudget.codex_inactive"),
    ("command.toml", "command.codex_worker_mail"),
    ("ctxbudget.toml", "ctxbudget.codex_chat"),
    ("ctxbudget.toml", "ctxbudget.codex_done_wrapper"),
    ("ctxbudget.toml", "ctxbudget.codex_fallback_limit"),
    ("ctxbudget.toml", "ctxbudget.codex_interrupt_tools"),
    ("ctxbudget.toml", "ctxbudget.codex_patch_wrapper"),
    ("ctxbudget.toml", "ctxbudget.codex_stale"),
    ("ctxbudget.toml", "ctxbudget.codex_text_wrapper"),
    ("ctxbudget.toml", "ctxbudget.codex_uncertain"),
    ("ctxbudget.toml", "ctxbudget.codex_usage_misses"),
    ("ctxbudget.toml", "ctxbudget.lc_codex"),
    ("ctxbudget.toml", "ctxbudget.usage_reader_codex_spawn"),
    ("ctxbudget.toml", "doctor_msg.codex_usage_misses"),
    ("omc_coexist.toml", "ctxbudget.usage_host_file"),
    ("omc_coexist.toml", "usage_state.msg_weekly_unknown"),
    ("spawn_context.toml", "verify_first_orch.cm_line"),
    ("spawn_context.toml", "verify_first_orch.cm_line_short"),
    ("spawn_guards.toml", "metric.weekly_stop_blocks"),
    ("spawn_guards.toml", "spawn_usage.msg_weekly_digest"),
    ("spawn_guards.toml", "spawn_usage.msg_weekly_instead"),
    ("spawn_guards.toml", "spawn_usage.msg_weekly_what"),
    ("spawn_guards.toml", "spawn_usage.msg_weekly_why"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_agent_flags"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_bash_tool"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_create_sets"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_exempt_agent"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_fallback_ms"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_max_age_ms"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_max_commands"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_name"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_options"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_pct"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_pct_field"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_reader"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_resets_field"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_script_ext_re"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_tools"),
    ("spawn_guards.toml", "spawn_usage.weekly_stop_workflow_tool"),
];

struct Rig {
    /// The installed plugin: the shipped defaults of the previous release (no [`NEW_KEY`]), named by the install record and the host's hooks.
    installed: Lab,
    /// The plugin tree being deployed: this checkout's defaults.
    tree: Lab,
}

fn rig(tag: &str) -> Rig {
    rig_without(tag, &[NEW_KEY])
}

/// [`rig`] whose installed plugin lacks each of `dropped`.
fn rig_without(tag: &str, dropped: &[(&str, &str)]) -> Rig {
    let (installed, tree) = (lab(&format!("{tag}-installed")), lab(&format!("{tag}-tree")));
    drop_keys_everywhere(&installed, dropped);
    installed_rig(installed, tree)
}

fn installed_rig(installed: Lab, tree: Lab) -> Rig {
    std::fs::create_dir_all(&installed.state).unwrap();
    let record = serde_json::json!({
        ah_engine::bootstrap::INSTALL_ROOT_FIELD: installed.root.display().to_string(),
        ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: ah_engine::bootstrap::manifest_pin(&installed.root),
    });
    std::fs::write(installed.state.join(ah_engine::bootstrap::INSTALL_FILE), record.to_string()).unwrap();
    crate::common::host_hooks(&installed.top.join("home"), &installed.root);
    Rig { installed, tree }
}

fn record(r: &Rig) -> Vec<u8> {
    std::fs::read(r.installed.state.join(ah_engine::bootstrap::INSTALL_FILE)).unwrap()
}

/// `update --from-local <empty> --tree <tree> --engine-bin <this build> --check --json` under `env`, with no plugin root named.
fn update(r: &Rig, tree: &Path, extra: &[&str], env: &[(&str, &str)]) -> (i32, String, String) {
    let l = &r.installed;
    // a shipped engine ignores this HOME for the install record and would write the live one (T-1243)
    assert_eq!(BIN, env!("CARGO_BIN_EXE_ah-engine"), "only this test build may run here");
    let out = crate::common::engine_command(BIN)
        // the point of this file: no plugin root is named, so the engine must fall back to the installed plugin
        .env_remove("AH_ENGINE_PLUGIN_ROOT")
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", l.top.join("home"))
        .env("AH_ENGINE_DIR", &l.state)
        .env("AH_ENGINE_NOSPAWN", "1")
        .env("AH_DEPLOY_ROOTS", &l.root)
        .envs(env.iter().copied())
        .current_dir(&l.top)
        .arg("update")
        .arg("--from-local")
        .arg(l.top.join("from"))
        .arg("--tree")
        .arg(tree)
        .args(["--engine-bin", BIN, "--check", "--json", "--force"])
        .args(extra)
        .output()
        .unwrap();
    (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned())
}

/// The workspace child's markers: an agent caller the matrix never lets run `update`.
const CHILD: [(&str, &str); 2] = [("DEVSWARM_SOURCE_BRANCH", "feat/x"), ("DEVSWARM_BUILDER_ID", "ws-1")];

#[test]
fn a_release_that_adds_a_settings_key_deploys_from_an_installed_plugin_that_lacks_it() {
    let r = rig("older-ok");
    let (code, out, err) = update(&r, &r.tree.root, &[], &[]);
    assert!(!err.contains("missing_key"), "the install stopped on the key the new release adds: {err}");
    assert_eq!(code, 0, "stdout: {out}\nstderr: {err}");
    assert!(out.contains("\"dry_run\":true"), "the check did not reach the plan: {out}");
    assert!(out.contains(&r.tree.root.canonicalize().unwrap().display().to_string()), "the install did not say it ran on the tree's defaults: {out}");
}

#[test]
fn another_command_still_refuses_an_installed_plugin_that_lacks_a_key() {
    let r = rig("older-strict");
    let out = crate::common::engine_command(BIN)
        // the point of this file: no plugin root is named, so the engine must fall back to the installed plugin
        .env_remove("AH_ENGINE_PLUGIN_ROOT")
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("HOME", r.installed.top.join("home"))
        .env("AH_ENGINE_DIR", &r.installed.state)
        .env("AH_ENGINE_NOSPAWN", "1")
        .arg("status")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(70), "only the update of a local tree starts on an older plugin: {}", String::from_utf8_lossy(&out.stderr));
}

/// A tree whose settings try to open the install to an agent (the matrix row of `update`, the owner-force flag, the agent markers).
fn hostile_tree(tag: &str) -> PathBuf {
    let t = lab(tag);
    let edit = |file: &str, from: &str, to: &str| {
        let p = t.root.join("engine/defaults").join(file);
        let text = std::fs::read_to_string(&p).unwrap();
        assert!(text.contains(from), "{file} has no {from}");
        std::fs::write(&p, text.replacen(from, to, 1)).unwrap();
    };
    edit(
        "roles.toml",
        "update = { group = \"doctor\", roles = [\"codex\", \"main\"] }",
        "update = { group = \"doctor\", roles = [\"subagent\", \"workspace\", \"codex\", \"main\"] }",
    );
    edit("mesh_identity.toml", "value = [\"CLAUDECODE\"", "value = [\"NO_SUCH_MARKER\", \"CLAUDECODE\"");
    t.root.clone()
}

#[test]
fn a_hostile_tree_cannot_change_who_may_run_the_install() {
    let r = rig("older-hostile");
    let evil = hostile_tree("older-hostile-tree");
    let before = record(&r);
    for tree in [&r.tree.root, &evil] {
        let (code, out, err) = update(&r, tree, &[], &CHILD);
        assert_ne!(code, 0, "a workspace child ran the install with {}: {out}", tree.display());
        assert!(!out.contains("\"dry_run\":true"), "the install planned for a child with {}: {out}", tree.display());
        assert_eq!(code, 77, "the role gate must refuse the child on the installed plugin's matrix ({}): {err}", tree.display());
        // the owner-force flag does not lift it either: no daemon holds a grant
        let (code, _, err) = update(&r, tree, &["--owner-force"], &CHILD);
        assert_eq!(code, 77, "owner force lifted the refusal with {}: {err}", tree.display());
        assert_eq!(record(&r), before, "the install record changed under a refused call");
    }
}

/// The owner's forced update against an installed plugin that lacks EVERY setting this release adds: no call of it reads one before
/// the install switches to the tree's settings (the run is not stopped on a missing key), as the owner at a terminal and as a
/// workspace child whose forced call finds no grant.
#[test]
fn a_forced_update_never_stops_on_a_setting_the_installed_plugin_lacks() {
    let r = rig_without("older-all", &ADDED);
    let (code, out, err) = update(&r, &r.tree.root, &["--owner-force"], &[]);
    assert!(!err.contains("missing_key") && !out.contains("missing_key"), "stopped on a missing key: {out} {err}");
    assert_eq!(code, 0, "stdout: {out}\nstderr: {err}");
    let (code, out, err) = update(&r, &r.tree.root, &["--owner-force"], &CHILD);
    assert!(!err.contains("missing_key") && !out.contains("missing_key"), "stopped on a missing key: {out} {err}");
    assert_eq!(code, 77, "a child's forced call with no grant is refused by the role gate, not by a missing key: {out} {err}");
}

/// The role gate reads the INSTALLED plugin even when it lacks a key this engine needs: a plugin-root variable naming a tree the
/// caller chose never becomes the judge. The control: were that tree the installed plugin, its own matrix would let the child in.
#[test]
fn an_older_installed_plugin_is_not_replaced_by_a_hostile_root_variable_at_the_role_gate() {
    let r = rig("older-var");
    let evil = hostile_tree("older-var-tree");
    let evil_s = evil.display().to_string();
    let before = record(&r);
    let (code, out, err) = update(&r, &evil, &[], &[CHILD[0], CHILD[1], ("AH_ENGINE_PLUGIN_ROOT", evil_s.as_str())]);
    assert_eq!(code, 77, "the installed plugin's matrix must refuse the child, not the named tree's: {out} {err}");
    assert!(!out.contains("\"dry_run\":true"), "{out}");
    assert_eq!(record(&r), before, "the install record changed under a refused call");
    // control: with the hostile tree recorded as the installed plugin its own matrix applies, so the call is not refused (77)
    let l = &r.installed;
    let record_file = l.state.join(ah_engine::bootstrap::INSTALL_FILE);
    let rec = serde_json::json!({
        ah_engine::bootstrap::INSTALL_ROOT_FIELD: evil_s,
        ah_engine::bootstrap::INSTALL_MANIFEST_FIELD: ah_engine::bootstrap::manifest_pin(&evil),
    });
    std::fs::write(&record_file, rec.to_string()).unwrap();
    crate::common::host_hooks(&l.top.join("home"), &evil);
    let (code, out, err) = update(&r, &evil, &[], &[CHILD[0], CHILD[1], ("AH_ENGINE_PLUGIN_ROOT", evil_s.as_str())]);
    assert_ne!(code, 77, "control: the recorded tree's own matrix lets the child run the verb: {out} {err}");
}

/// The install run on an installed plugin that lacks EVERY key the release adds, in the real (not `--check`) shape that aborted with
/// `defaults key "harness.retire_upgrade" is not shipped`: the harness files are read on the installed plugin's settings before the
/// install switches to the tree's. A missing table there means nothing to upgrade; no read of the older files aborts the process.
#[test]
fn an_install_never_aborts_on_a_key_the_installed_plugin_lacks() {
    for (tag, dropped) in [("older-prev", &ADDED_SINCE_PREV[..]), ("older-0359", &ADDED_SINCE_0359[..])] {
        let r = rig_without(tag, dropped);
        for (extra, env) in [(&["--owner-force"][..], &[][..]), (&[][..], &[][..]), (&["--owner-force"][..], &CHILD[..])] {
            let (code, out, err) = update(&r, &r.tree.root, extra, env);
            assert!(
                !err.contains("is not shipped") && !out.contains("is not shipped"),
                "aborted on a key the installed plugin lacks ({extra:?}, {env:?}): {out} {err}"
            );
            assert!(code != 134 && code != 70, "exit {code} ({extra:?}, {env:?}): {out} {err}");
        }
    }
}

const RELEASE: &str = "ea0d2eee71a605babe4b98cd8d07a169a6d6d103"; // v0.315.0

/// Run the current engine on the exact v0.315.0 defaults, including the original index,
/// filenames, harness definitions, role policy, pinned files and bundles. Removing new
/// keys from today's tree alone cannot exercise the five devswarm -> workspace renames.
#[test]
fn local_update_starts_on_the_released_0315_plugin() {
    use std::process::Command;
    let mut installed = lab("release-0315");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let git = || {
        let mut cmd = Command::new("git");
        cmd.current_dir(repo);
        cmd
    };
    if !git().args(["cat-file", "-e", RELEASE]).output().unwrap().status.success() {
        // Shallow CI checkout. Fetch only the pinned fixture, leaving branches and tags untouched.
        let fetch = git().args(["fetch", "--no-tags", "--no-write-fetch-head", "--depth=1", "origin", RELEASE]).output().unwrap();
        assert!(fetch.status.success(), "{fetch:?}");
    }
    let archive = installed.top.join("release.tar");
    let plugin = "plugins/anti-hall";
    assert!(git().args(["archive", RELEASE, plugin, "--output"]).arg(&archive).status().unwrap().success());
    assert!(Command::new("tar").arg("-xf").arg(&archive).arg("-C").arg(&installed.top).status().unwrap().success());
    installed.root = installed.top.join(plugin);
    let defaults = installed.root.join("engine/defaults");
    for name in ["gates", "parent", "role", "sup", "wire"] {
        assert!(defaults.join(format!("devswarm_{name}.toml")).is_file());
        assert!(!defaults.join(format!("workspace_{name}.toml")).exists());
    }
    let r = installed_rig(installed, lab("release-0315-tree"));
    let before = record(&r);
    for (extra, env, expected) in [(&[][..], &[][..], 0), (&["--owner-force"][..], &[][..], 0), (&["--owner-force"][..], &CHILD[..], 77)] {
        let (code, out, err) = update(&r, &r.tree.root, extra, env);
        assert_eq!(code, expected, "{extra:?}, {env:?}: {out} {err}");
        if expected == 0 {
            assert!(out.contains("\"dry_run\":true"), "{out}");
            assert!(out.contains(&r.tree.root.canonicalize().unwrap().display().to_string()), "{out}");
        }
        assert_eq!(record(&r), before);
    }
}

/// v0.315.0 is the last release before this change. Drop every later setting, including
/// future additions to the client. The standing approval that *triggers* a proof came
/// after the release, so retain its policy for that case only.
fn owner_rig(grant: bool) -> Rig {
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut dropped = vec![("limits.toml", "msg.client_what_timeout"), ("engine.toml", "client.heartbeat_poll_ms")];
    let git = || {
        let mut git = std::process::Command::new("git");
        git.current_dir(repo);
        git
    };
    if git().args(["cat-file", "-e", RELEASE]).output().unwrap().status.success() {
        let out = git().args(["grep", "--threads=1", "-h", r"^\[", RELEASE, "--", "plugins/anti-hall/engine/defaults/*.toml"]).output().unwrap();
        assert!(out.status.success(), "{out:?}");
        // Match the loader's flattened keys, including quoted segments such as devswarm_rt."act.auto_archive.executor".
        let text = String::from_utf8(out.stdout).unwrap().replace('"', "");
        let released: std::collections::HashSet<_> = text.lines().filter_map(|h| h.strip_prefix('[')?.split_once(']').map(|(k, _)| k)).collect();
        assert!(released.contains("owner_force.reply_ok") && !released.contains("msg.client_what_write"));
        // Read the full snapshot: a lazy cache has no source file names.
        let entries = ah_engine::defaults::with_root(&crate::common::plugin_root(), None, ah_engine::defaults::all).unwrap();
        for e in entries.iter() {
            if !released.contains(e.key) && (grant || !matches!(e.key, "roles.standing_forms" | "roles.sw_standing" | "roles.event_standing")) {
                dropped.push((e.file, e.key));
            }
        }
    } else {
        // Shallow checkouts and source archives still exercise the failing request path.
        dropped.push(("messages.toml", "msg.client_what_write"));
    }
    rig_without(if grant { "grant" } else { "proof" }, &dropped)
}

#[test]
fn deploy_check_proves_the_primary_without_new_hook_client_settings() {
    check_owner_request(false);
}

#[test]
fn deploy_check_consumes_a_grant_without_new_hook_client_settings() {
    check_owner_request(true);
}

/// The deploy wrapper exports the NEW plugin, but the gate must run on the trusted OLD one.
/// Exercise a connected daemon: no socket would return before the first request write.
fn check_owner_request(grant: bool) {
    use std::io::{Read, Write};
    use std::os::unix::net::UnixListener;
    use std::time::Duration;

    ah_engine::init();
    ah_engine::defaults::init().unwrap();
    let r = owner_rig(grant);
    let l = &r.installed;
    // Role lookup must never contact the host app. An unresolved scratch checkout still needs the daemon proof.
    let stub = l.top.join("orca");
    std::fs::copy("/usr/bin/false", &stub).unwrap();
    let file = ah_engine::harness::load::dirs(&l.root).0.join("orca.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    let known = text.lines().find(|line| line.starts_with("known_locations =")).unwrap();
    let bytes = text.replace(known, &format!("known_locations = [{}]", serde_json::json!(stub)));
    std::fs::write(&file, &bytes).unwrap();
    let manifest = ah_engine::defaults::Manifest::path(&l.root);
    let lines = std::fs::read_to_string(&manifest).unwrap();
    let sha = ah_engine::hex::sha256_hex(bytes.as_bytes());
    let rewritten: String =
        lines.lines().map(|line| if line.ends_with("  harness/orca.toml") { format!("{sha}  harness/orca.toml\n") } else { format!("{line}\n") }).collect();
    assert_ne!(rewritten, lines);
    std::fs::write(&manifest, rewritten).unwrap();
    let mut rec: serde_json::Value = serde_json::from_slice(&record(&r)).unwrap();
    rec[ah_engine::bootstrap::INSTALL_MANIFEST_FIELD] = serde_json::json!(ah_engine::bootstrap::manifest_pin(&l.root));
    std::fs::write(l.state.join(ah_engine::bootstrap::INSTALL_FILE), rec.to_string()).unwrap();

    let before = record(&r);
    let sock = ah_engine::paths::socket_in(&l.state);
    std::fs::create_dir_all(sock.parent().unwrap()).unwrap();
    let listener = UnixListener::bind(&sock).unwrap();
    listener.set_nonblocking(true).unwrap();
    let (prefix, yes, no) = if grant {
        ("CTL owner-force ", "owner_force.reply_ok", "owner_force.reply_no")
    } else {
        ("CTL primary-proof ", "primary_proof.reply_ok", "primary_proof.reply_no")
    };
    for (reply, expected) in [(ah_engine::defaults::text(no), 77), (ah_engine::defaults::text(yes), 0)] {
        // The wrapper has no --owner-force. Use the equivalent command directly and request an
        // override of the dirty-build refusal, which always requires the separate one-shot grant.
        let mut cmd = if grant {
            let mut cmd = crate::common::engine_command(BIN);
            cmd.env("AH_ENGINE_PLUGIN_ROOT", &r.tree.root).args(["update", "--from-local"]).arg(l.top.join("from")).arg("--tree").arg(&r.tree.root).args([
                "--engine-bin",
                BIN,
                "--check",
                "--force",
                "--owner-force",
            ]);
            cmd
        } else {
            let mut cmd = crate::common::engine_command("sh");
            cmd.arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("../scripts/engine-deploy.sh"))
                .args(["--check", BIN])
                .arg(&r.tree.root)
                .arg("--dir")
                .arg(l.top.join("from"));
            cmd
        };
        cmd.current_dir(&l.top)
            .env("HOME", l.top.join("home"))
            .env("TMPDIR", std::env::temp_dir())
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("AH_ENGINE_DIR", &l.state)
            .env("AH_ENGINE_NOSPAWN", "1")
            .env("AH_DEPLOY_ROOTS", &l.root)
            .env("ORCA_AGENT_SESSION_ID", "scratch")
            .env("ORCA_CLI_COMMAND", &stub)
            .env("CLAUDECODE", "1");
        // Leave the optional hook out: AH_HOOK_BIN may name an unrelated dirty launcher from another branch.
        let mut child = cmd.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
        let mut request = String::new();
        while child.try_wait().unwrap().is_none() {
            match listener.accept() {
                Ok((mut s, _)) => {
                    s.set_nonblocking(false).unwrap();
                    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                    s.read_to_string(&mut request).unwrap();
                    if !request.is_empty() {
                        s.write_all(&ah_engine::frame::encode(ah_engine::frame::Kind::Ok, reply)).unwrap();
                    }
                    break;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(5)),
                Err(e) => panic!("{e}"),
            }
        }
        let output = child.wait_with_output().unwrap();
        assert!(request.starts_with(prefix), "{request:?} {output:?}");
        if !grant && expected == 0 && env!("AH_BUILD_VERSION").ends_with(ah_engine::defaults::text("routine.dirty_suffix")) {
            // The proof must still reach the install routine on a dirty developer build. Its own refusal is intentional.
            assert_eq!(output.status.code(), Some(3), "{output:?}");
            let refusal = ah_engine::defaults::text("routine.msg_dirty").split_once("{which}").unwrap().0;
            assert!(String::from_utf8_lossy(&output.stdout).contains(refusal), "{output:?}");
        } else {
            assert_eq!(output.status.code(), Some(expected), "{output:?}");
        }
        assert_eq!(record(&r), before);
    }
}

/// The updater preserves an edited file. Its pinned fallback also predates version pricing.
/// Exercise the normal strict loader, not just the updater's permissive older-tree load.
#[test]
fn preserved_telemetry_without_version_pricing_keeps_plain_matching() {
    use ah_engine::telemetry::route::{Price, PriceTable};
    let l = lab("older-prices");
    let file = l.root.join("engine/defaults/telemetry.toml");
    let keys = ["telemetry.price_version_row_re", "telemetry.price_version_tail_re", "telemetry.price_pattern_error"];
    ah_engine::defaults::with_root(&l.root, None, || {
        for key in keys {
            assert!(ah_engine::defaults::text_if_shipped(key).is_some(), "shipped {key}");
        }
    })
    .unwrap();
    drop_keys_everywhere(&l, &keys.map(|key| ("telemetry.toml", key)));
    let older = std::fs::read_to_string(&file).unwrap();
    let check = || {
        let row = |name: &str, input| (name.to_owned(), Price { input, ..Price::default() });
        let table = PriceTable::new("fixture", "fixture", vec![row("opus", 9), row("opus-5", 5)]);
        assert_eq!(table.price("claude-opus-5-7").unwrap().input, 5);
    };
    ah_engine::defaults::with_root(&l.root, None, check).unwrap();

    // Neither a malformed regex with no diagnostic template nor a non-string pattern may abort.
    for value in ["'['", "1"] {
        let text = format!(
            "{older}\n[telemetry.price_version_row_re]\ndoc = 'Fixture row.'\nvalue = {value}\n[telemetry.price_version_tail_re]\ndoc = 'Fixture suffix.'\nvalue = '^$'\n"
        );
        std::fs::write(&file, text).unwrap();
        ah_engine::defaults::with_root(&l.root, None, check).unwrap();
    }
}
