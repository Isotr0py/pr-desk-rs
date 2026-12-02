//! Structured review presentation and natural-language review interactions.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use egui::{Color32, Key, Modifiers, RichText, Ui};
use pr_desk_rs::diffview::LineKind;
use pr_desk_rs::i18n::{tr, trf};
use pr_desk_rs::review::hunks::{LineSide, SourceCitation};
use pr_desk_rs::review::report::{
    AgentRecord, AgentStatus, FindingSeverity, ReviewReport, ReviewStatus, ReviewVerdict,
    ValidationStatus,
};
use pr_desk_rs::review::store::{
    InteractionAction, ReviewAnchor, ReviewInteraction, ReviewMessage, ReviewRoleResult,
};
use serde_json::Value;

use crate::state::{App, LockRecover, ReviewProps, review_props_from_projection};
use crate::ui_components::{
    badge, empty_state, inline_error, kind_color, progress_bar, score_color, score_tint,
    score_tone, section, section_heading, severity_color,
};
use crate::ui_detail_model::{
    elapsed_text, quality_dimension_label, quality_dimensions_title, quality_provenance_labels,
    quality_score_text,
};
use crate::{EguiApp, worker};

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct ReviewDraftKey {
    profile: String,
    repo: String,
    number: i64,
    run_id: String,
    head_sha: String,
}

#[derive(Clone, Debug, Default)]
struct ReviewDraft {
    text: String,
    anchor: ReviewAnchor,
    error: String,
}

#[derive(Default)]
pub(crate) struct ReviewUiState {
    drafts: HashMap<ReviewDraftKey, ReviewDraft>,
    client_sequence: u64,
}

impl ReviewUiState {
    fn draft(&self, key: &ReviewDraftKey) -> ReviewDraft {
        self.drafts.get(key).cloned().unwrap_or_default()
    }

    fn draft_mut(&mut self, key: &ReviewDraftKey) -> &mut ReviewDraft {
        self.drafts.entry(key.clone()).or_default()
    }

    fn next_client_id(&mut self) -> String {
        self.client_sequence = self.client_sequence.wrapping_add(1);
        let nanos = chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default();
        format!("desktop-{nanos}-{}", self.client_sequence)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ComposerAvailability {
    Ready,
    ReadOnly,
    Running,
    ReportRequired,
}

fn message_pending(message: &ReviewMessage) -> bool {
    message.role == "user" && matches!(message.status.as_str(), "queued" | "running")
}

fn run_pending(review: &ReviewProps, panel_status: &str) -> bool {
    matches!(panel_status, "queued" | "running")
        || review
            .run
            .as_ref()
            .is_some_and(|run| matches!(run.status.as_str(), "queued" | "running"))
        || review.discussion.iter().any(message_pending)
}

fn previous_report(review: &ReviewProps) -> bool {
    review.run.as_ref().is_some_and(|run| {
        review.report.is_some() && review.report_run_id.as_deref() != Some(run.id.as_str())
    })
}

fn report_read_only(review: &ReviewProps, report: &ReviewReport, current_head: &str) -> bool {
    previous_report(review)
        || review.read_only
        || review.stale
        || (!report.head_sha.is_empty()
            && !current_head.is_empty()
            && report.head_sha != current_head)
}

fn can_anchor_report(review: &ReviewProps, report: &ReviewReport, current_head: &str) -> bool {
    review.run.is_some() && !report_read_only(review, report, current_head)
}

fn composer_availability(review: &ReviewProps, panel_status: &str) -> ComposerAvailability {
    if review.read_only {
        ComposerAvailability::ReadOnly
    } else if run_pending(review, panel_status) {
        ComposerAvailability::Running
    } else if review.run.as_ref().is_some_and(|run| {
        review.report.is_none()
            || previous_report(review)
            || !matches!(run.status.as_str(), "complete" | "partial")
    }) {
        ComposerAvailability::ReportRequired
    } else {
        ComposerAvailability::Ready
    }
}

fn submit_shortcut(focused: bool, key: Key, modifiers: Modifiers) -> bool {
    focused && key == Key::Enter && (modifiers.command || modifiers.ctrl)
}

fn apply_report_projection(props: &mut ReviewProps, report: &ReviewReport, lang: &str) {
    props.has = true;
    if props.head_sha.is_empty() {
        props.head_sha = report.head_sha.clone();
    }
    if props.summary.is_empty() {
        props.summary = report.summary.clone();
    }
    if props.score.is_none() {
        props.score = report.score.map(|score| score as f32);
    }
    if props.dimensions.is_empty() {
        props.dimensions = report
            .dimensions
            .as_object()
            .map(|dimensions| {
                dimensions
                    .iter()
                    .map(|(key, value)| {
                        (
                            crate::state::dim_label(key, lang).to_string(),
                            value.as_f64().unwrap_or(0.0) as f32,
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
    }
    if props.reviewed_at.is_empty() {
        props.reviewed_at = report.captured_at.clone();
    }
}

pub(crate) fn retain_previous_report(next: &mut ReviewProps, previous: &ReviewProps) {
    if next.report.is_some() || next.run.is_none() {
        return;
    }
    let Some(report) = previous.report.clone() else {
        return;
    };
    if next
        .run
        .as_ref()
        .is_some_and(|run| run.repo == report.repo && run.number == report.number)
    {
        next.report = Some(report);
        next.report_run_id = previous.report_run_id.clone();
    }
}

pub(crate) fn desktop_review_props(
    legacy: Option<&Value>,
    projection: Option<pr_desk_rs::review::store::ReviewProjection>,
    lang: &str,
    previous: Option<&ReviewProps>,
) -> ReviewProps {
    let mut props = if let Some(projection) = projection {
        review_props_from_projection(legacy, projection, lang).0
    } else {
        crate::state::review_props(legacy, lang)
    };
    if props.report.is_none() {
        if let Some(previous) = previous {
            retain_previous_report(&mut props, previous);
        }
    }
    if let Some(report) = props.report.clone() {
        apply_report_projection(&mut props, &report, lang);
    }
    props
}

pub(crate) fn review_props_from_store(
    app: &Arc<Mutex<App>>,
    repo: &str,
    number: i64,
    head_sha: &str,
    lang: &str,
    previous: Option<&ReviewProps>,
) -> ReviewProps {
    let (legacy, projection) = {
        let app = app.lock_recover();
        (
            app.db.get_review(repo, number).ok().flatten(),
            pr_desk_rs::review::store::load_review_projection(&app.db, repo, number, head_sha).ok(),
        )
    };
    desktop_review_props(legacy.as_ref(), projection, lang, previous)
}

impl EguiApp {
    fn review_draft_key(&self) -> Option<ReviewDraftKey> {
        let request = self.panel_requested.as_ref()?;
        let panel = self.panel.as_ref()?;
        let run = panel.review.run.as_ref();
        Some(ReviewDraftKey {
            profile: request.profile.clone(),
            repo: panel.repo.clone(),
            number: panel.number,
            run_id: run.map(|run| run.id.clone()).unwrap_or_default(),
            head_sha: panel.head_sha.clone(),
        })
    }

    pub(crate) fn set_review_draft_text(&mut self, text: String) {
        if let Some(key) = self.review_draft_key() {
            let draft = self.review_ui.draft_mut(&key);
            draft.text = text;
            draft.error.clear();
        }
    }

    fn set_review_anchor(&mut self, anchor: ReviewAnchor) {
        if let Some(key) = self.review_draft_key() {
            let draft = self.review_ui.draft_mut(&key);
            draft.anchor = anchor;
            draft.error.clear();
        }
    }

    pub(crate) fn current_review_draft_debug(
        &self,
    ) -> (usize, Option<String>, Option<String>, usize) {
        let Some(key) = self.review_draft_key() else {
            return (0, None, None, 0);
        };
        let draft = self.review_ui.draft(&key);
        (
            draft.text.chars().count(),
            draft.anchor.finding_id,
            draft.anchor.hunk_id,
            self.review_ui.drafts.len(),
        )
    }

    pub(crate) fn send_current_review_interaction(&mut self) {
        let Some(key) = self.review_draft_key() else {
            return;
        };
        let Some((panel_status, draft)) = self
            .panel
            .as_ref()
            .map(|panel| (panel.review_status.clone(), self.review_ui.draft(&key)))
        else {
            return;
        };
        let Some(review) = self.panel.as_ref().map(|panel| panel.review.clone()) else {
            return;
        };
        if composer_availability(&review, &panel_status) != ComposerAvailability::Ready
            || draft.text.trim().is_empty()
        {
            return;
        }
        let client_id = self.review_ui.next_client_id();
        let request = ReviewInteraction {
            repo: key.repo.clone(),
            number: key.number,
            client_id,
            text: draft.text.trim().to_string(),
            anchor: draft.anchor.clone(),
            retry: false,
        };
        self.dispatch_review_interaction(request, Some(key));
    }

    fn retry_review_interaction(&mut self, mut request: ReviewInteraction) {
        request.retry = true;
        self.dispatch_review_interaction(request, None);
    }

    fn dispatch_review_interaction(
        &mut self,
        request: ReviewInteraction,
        clear_draft: Option<ReviewDraftKey>,
    ) {
        let prepared = worker::prepare_review_interaction(&self.app, &request);
        let preparation = match prepared {
            Ok(preparation) => preparation,
            Err(error) => {
                let lang = self.lang();
                let message = trf(&lang, "review_request_failed", &[&error.to_string()]);
                if let Some(key) = clear_draft.or_else(|| self.review_draft_key()) {
                    self.review_ui.draft_mut(&key).error = message;
                } else {
                    self.set_transient_status(message);
                }
                return;
            }
        };
        let action = preparation.action;
        let queued = self
            .cmd_tx
            .send(crate::state::Cmd::RunReviewInteraction {
                request,
                preparation,
            })
            .is_ok();
        if !queued {
            let lang = self.lang();
            let message = tr(&lang, "review_queue_failed").to_string();
            if let Some(key) = clear_draft.or_else(|| self.review_draft_key()) {
                self.review_ui.draft_mut(&key).error = message;
            }
            return;
        }
        if let Some(key) = clear_draft {
            let draft = self.review_ui.draft_mut(&key);
            draft.text.clear();
            draft.anchor = ReviewAnchor::default();
            draft.error.clear();
        }
        let lang = self.lang();
        if let Some(panel) = self.panel.as_mut() {
            let previous = panel.review.clone();
            let (repo, number, head) = (panel.repo.clone(), panel.number, panel.head_sha.clone());
            panel.review =
                review_props_from_store(&self.app, &repo, number, &head, &lang, Some(&previous));
            if action == InteractionAction::StartReview {
                panel.review_status = "queued".into();
                panel.review_progress = tr(&lang, "review_queued_progress").to_string();
                self.review_run_started = Some(std::time::Instant::now());
            }
        }
        self.set_transient_status(tr(&lang, "review_feedback_queued").to_string());
    }
}

fn markdown(app: &mut EguiApp, ui: &mut Ui, text: &str) {
    egui_commonmark::CommonMarkViewer::new().show(ui, &mut app.md_cache, text);
}

fn verdict_label(verdict: ReviewVerdict, lang: &str) -> &'static str {
    tr(
        lang,
        match verdict {
            ReviewVerdict::Ready => "review_verdict_ready",
            ReviewVerdict::NeedsChanges => "review_verdict_needs_changes",
            ReviewVerdict::NeedsDiscussion => "review_verdict_needs_discussion",
        },
    )
}

fn phase_label(phase: &str, lang: &str) -> &'static str {
    let key = match phase {
        "queued" => "review_phase_queued",
        "planning" => "review_phase_planning",
        "wave_1" => "review_phase_wave_1",
        "wave_2" => "review_phase_wave_2",
        "validating" | "summarizing" => "review_phase_validating",
        "discussion_route" => "review_phase_discussion_route",
        "discussion" => "review_phase_discussion",
        "complete" | "done" => "review_phase_complete",
        "partial" => "review_report_partial",
        "failed" => "review_phase_failed",
        "interrupted" => "review_phase_interrupted",
        _ => "review_phase_unknown",
    };
    tr(lang, key)
}

fn activity_section(
    app: &EguiApp,
    ui: &mut Ui,
    review: &ReviewProps,
    panel_status: &str,
    progress: &str,
    lang: &str,
) {
    let effective_status = review
        .run
        .as_ref()
        .map(|run| run.status.as_str())
        .unwrap_or(panel_status);
    let active = run_pending(review, panel_status);
    let phase = review
        .run
        .as_ref()
        .map(|run| {
            if run.status == "complete" && active {
                "discussion"
            } else {
                run.phase.as_str()
            }
        })
        .unwrap_or(effective_status);
    let status =
        (!effective_status.is_empty()).then(|| activity_status(effective_status, lang).to_string());
    section(ui, |ui| {
        section_heading(ui, tr(lang, "review_activity_title"), status);
        if review.run.is_none() && effective_status.is_empty() && progress.is_empty() {
            ui.weak(tr(lang, "review_activity_empty"));
            return;
        }
        ui.horizontal_wrapped(|ui| {
            if active {
                ui.spinner();
            }
            let color = if effective_status == "failed" || panel_status == "failed" {
                kind_color(LineKind::Del, ui.visuals().dark_mode)
            } else if effective_status == "partial" || review.stale {
                Color32::from_rgb(191, 135, 0)
            } else {
                ui.visuals().text_color()
            };
            ui.colored_label(color, RichText::new(phase_label(phase, lang)).strong());
            if review.stale {
                badge(
                    ui,
                    tr(lang, "review_stale_head"),
                    Color32::from_rgb(191, 135, 0),
                );
            }
        });
        let error = review.run.as_ref().and_then(|run| run.error.as_deref());
        let detail = if progress.is_empty() {
            error.unwrap_or("")
        } else {
            progress
        };
        if detail.is_empty() {
            ui.weak(tr(lang, "review_activity_waiting"));
        } else {
            ui.add(egui::Label::new(detail).wrap());
        }
        ui.horizontal_wrapped(|ui| {
            let agent = review
                .run
                .as_ref()
                .and_then(|run| run.agent_id.as_deref())
                .unwrap_or(if phase.contains("discussion") || phase == "planning" {
                    "coordinator"
                } else {
                    "agent team"
                });
            ui.weak(agent);
            if let Some(run) = &review.run {
                ui.monospace(&run.id);
            }
            if let Some(started) = app.review_run_started {
                ui.weak(elapsed_text(started.elapsed().as_secs()));
            }
        });
        if active {
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_secs(1));
        }
        if let Some(error) = error.filter(|_| !progress.is_empty()) {
            inline_error(ui, error);
        }
        if review.stale {
            ui.weak(tr(lang, "review_stale_hint"));
        }
        for activity in &review.activity {
            activity_row(ui, activity, lang);
        }
    });
    ui.add_space(8.0);
}

fn citation_location(citation: &SourceCitation) -> String {
    if citation.start_line == citation.end_line {
        format!("{}:{}", citation.path, citation.start_line)
    } else {
        format!(
            "{}:{}-{}",
            citation.path, citation.start_line, citation.end_line
        )
    }
}

fn citation_lines(citation: &SourceCitation) -> Vec<(LineKind, String, i32)> {
    let numbered = citation
        .excerpt
        .lines()
        .filter_map(|line| {
            let (number, text) = line.split_once(" | ")?;
            let number = number.trim().parse::<i32>().ok()?;
            Some((
                pr_desk_rs::diffview::classify_line(text),
                text.to_string(),
                number,
            ))
        })
        .collect::<Vec<_>>();
    if numbered.is_empty() {
        pr_desk_rs::diffview::numbered_lines(&citation.excerpt)
    } else {
        numbered
    }
}

fn citation_view(
    app: &mut EguiApp,
    ui: &mut Ui,
    citation: &SourceCitation,
    finding_id: Option<&str>,
    can_anchor: bool,
    lang: &str,
    id: &str,
) {
    egui::Frame::new()
        .fill(ui.visuals().extreme_bg_color)
        .corner_radius(5.0)
        .inner_margin(egui::Margin::same(7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.monospace(citation_location(citation));
                badge(ui, &citation.hunk_id, ui.visuals().weak_text_color());
                ui.weak(tr(
                    lang,
                    match citation.side {
                        LineSide::Old => "review_old_side",
                        LineSide::New => "review_new_side",
                    },
                ));
                if can_anchor && ui.small_button(tr(lang, "review_anchor_hunk")).clicked() {
                    app.set_review_anchor(ReviewAnchor {
                        finding_id: finding_id.map(str::to_string),
                        hunk_id: Some(citation.hunk_id.clone()),
                    });
                }
            });
            let lines = citation_lines(citation);
            crate::ui_detail::render_diff_lines(ui, &lines, id);
        });
    ui.add_space(5.0);
}

fn verdict_section(
    app: &mut EguiApp,
    ui: &mut Ui,
    review: &ReviewProps,
    report: &ReviewReport,
    current_head: &str,
    lang: &str,
) {
    section(ui, |ui| {
        ui.weak(tr(lang, "review_verdict_title"));
        ui.horizontal_wrapped(|ui| {
            let color = match report.verdict {
                ReviewVerdict::Ready => kind_color(LineKind::Add, ui.visuals().dark_mode),
                ReviewVerdict::NeedsChanges => kind_color(LineKind::Del, ui.visuals().dark_mode),
                ReviewVerdict::NeedsDiscussion => Color32::from_rgb(191, 135, 0),
            };
            ui.label(
                RichText::new(verdict_label(report.verdict, lang))
                    .size(20.0)
                    .strong()
                    .color(color),
            );
            badge(
                ui,
                tr(
                    lang,
                    if report.status == ReviewStatus::Partial {
                        "review_report_partial"
                    } else {
                        "review_report_complete"
                    },
                ),
                if report.status == ReviewStatus::Partial {
                    Color32::from_rgb(191, 135, 0)
                } else {
                    ui.visuals().weak_text_color()
                },
            );
            if previous_report(review) {
                badge(
                    ui,
                    tr(lang, "review_previous_read_only"),
                    ui.visuals().weak_text_color(),
                );
            } else if report_read_only(review, report, current_head) {
                badge(
                    ui,
                    tr(lang, "review_read_only_badge"),
                    ui.visuals().weak_text_color(),
                );
            }
        });
        ui.weak(format!(
            "Head {} · {}",
            if report.head_sha.is_empty() {
                "unknown"
            } else {
                &report.head_sha
            },
            report.captured_at
        ));
        ui.add_space(5.0);
        if report.summary.is_empty() {
            ui.weak(tr(lang, "no_summary"));
        } else {
            markdown(app, ui, &report.summary);
        }
    });
    ui.add_space(8.0);
}

fn changes_section(
    app: &mut EguiApp,
    ui: &mut Ui,
    review: &ReviewProps,
    report: &ReviewReport,
    current_head: &str,
    lang: &str,
) {
    section(ui, |ui| {
        section_heading(
            ui,
            tr(lang, "review_changes_title"),
            Some(report.change_guide.len().to_string()),
        );
        if report.change_guide.is_empty() {
            ui.weak(tr(lang, "review_no_changes"));
        }
        let can_anchor = can_anchor_report(review, report, current_head);
        for (index, entry) in report.change_guide.iter().enumerate() {
            ui.strong(&entry.title);
            markdown(app, ui, &entry.detail);
            for (citation_index, citation) in entry.citations.iter().enumerate() {
                citation_view(
                    app,
                    ui,
                    citation,
                    None,
                    can_anchor,
                    lang,
                    &format!("change-{index}-{citation_index}"),
                );
            }
            if index + 1 < report.change_guide.len() {
                ui.separator();
            }
        }
    });
    ui.add_space(8.0);
}

fn finding_severity(severity: FindingSeverity) -> &'static str {
    match severity {
        FindingSeverity::Critical => "critical",
        FindingSeverity::High => "high",
        FindingSeverity::Medium => "medium",
        FindingSeverity::Low => "low",
    }
}

fn findings_section(
    app: &mut EguiApp,
    ui: &mut Ui,
    review: &ReviewProps,
    report: &ReviewReport,
    current_head: &str,
    lang: &str,
) {
    section(ui, |ui| {
        section_heading(
            ui,
            tr(lang, "review_findings_title"),
            Some(report.findings.len().to_string()),
        );
        if report.findings.is_empty() {
            ui.colored_label(
                kind_color(LineKind::Add, ui.visuals().dark_mode),
                tr(lang, "review_no_findings"),
            );
        }
        let can_anchor = can_anchor_report(review, report, current_head);
        for (index, finding) in report.findings.iter().enumerate() {
            let severity = finding_severity(finding.severity);
            egui::Frame::new()
                .stroke(egui::Stroke::new(
                    1.0,
                    severity_color(severity, ui.visuals().dark_mode),
                ))
                .corner_radius(6.0)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(
                            severity_color(severity, ui.visuals().dark_mode),
                            severity,
                        );
                        ui.weak(&finding.category);
                        if can_anchor
                            && ui.small_button(tr(lang, "review_anchor_finding")).clicked()
                        {
                            app.set_review_anchor(ReviewAnchor {
                                finding_id: Some(finding.id.clone()),
                                hunk_id: None,
                            });
                        }
                    });
                    ui.strong(&finding.title);
                    markdown(app, ui, &finding.detail);
                    if !finding.suggestion.is_empty() {
                        ui.strong(tr(lang, "review_suggestion"));
                        markdown(app, ui, &finding.suggestion);
                    }
                    if !finding.agent_ids.is_empty() {
                        ui.weak(finding.agent_ids.join(" · "));
                    }
                    for (citation_index, citation) in finding.citations.iter().enumerate() {
                        citation_view(
                            app,
                            ui,
                            citation,
                            Some(&finding.id),
                            can_anchor,
                            lang,
                            &format!("finding-{index}-{citation_index}"),
                        );
                    }
                });
            ui.add_space(6.0);
        }
    });
    ui.add_space(8.0);
}

fn validation_label(status: ValidationStatus, lang: &str) -> &'static str {
    tr(
        lang,
        match status {
            ValidationStatus::Inspected => "review_validation_inspected",
            ValidationStatus::Partial => "review_validation_partial",
            ValidationStatus::NotRun => "review_validation_not_run",
            ValidationStatus::Failed => "review_validation_failed",
        },
    )
}

fn validation_coverage_section(
    app: &mut EguiApp,
    ui: &mut Ui,
    review: &ReviewProps,
    report: &ReviewReport,
    current_head: &str,
    lang: &str,
) {
    section(ui, |ui| {
        section_heading(ui, tr(lang, "review_validation_title"), None);
        badge(
            ui,
            validation_label(report.validation.status, lang),
            ui.visuals().weak_text_color(),
        );
        if report.validation.checks.is_empty() {
            ui.weak(tr(lang, "review_no_validation_checks"));
        }
        for check in &report.validation.checks {
            ui.horizontal_wrapped(|ui| {
                ui.strong(&check.name);
                ui.weak(validation_label(check.status, lang));
                if let Some(agent) = &check.agent_id {
                    ui.weak(agent);
                }
            });
            if !check.detail.is_empty() {
                ui.add(egui::Label::new(&check.detail).wrap());
            }
        }
        if !report.validation.note.is_empty() {
            markdown(app, ui, &report.validation.note);
        }
        ui.separator();
        section_heading(ui, tr(lang, "review_coverage_title"), None);
        ui.strong(trf(
            lang,
            "review_coverage_line",
            &[
                &report.coverage.covered_hunks.to_string(),
                &report.coverage.total_hunks.to_string(),
                &format!("{:.1}", report.coverage.percent),
            ],
        ));
        progress_bar(
            ui,
            (report.coverage.percent / 100.0) as f32,
            if report.coverage.is_complete() {
                kind_color(LineKind::Add, ui.visuals().dark_mode)
            } else {
                Color32::from_rgb(191, 135, 0)
            },
            6.0,
        );
        if !report.coverage.uncovered_hunk_ids.is_empty() {
            ui.weak(tr(lang, "review_uncovered_title"));
            ui.horizontal_wrapped(|ui| {
                for hunk_id in &report.coverage.uncovered_hunk_ids {
                    if can_anchor_report(review, report, current_head) {
                        if ui.small_button(hunk_id).clicked() {
                            app.set_review_anchor(ReviewAnchor {
                                finding_id: None,
                                hunk_id: Some(hunk_id.clone()),
                            });
                        }
                    } else {
                        ui.monospace(hunk_id);
                    }
                }
            });
        }
        for file in &report.coverage.files {
            ui.horizontal_wrapped(|ui| {
                ui.monospace(&file.path);
                ui.weak(format!("{}/{}", file.covered_hunks, file.total_hunks));
            });
        }
        if !report.coverage.excluded_files.is_empty() {
            ui.weak(tr(lang, "review_excluded_files"));
            for file in &report.coverage.excluded_files {
                ui.horizontal_wrapped(|ui| {
                    ui.monospace(&file.path);
                    ui.weak(&file.reason);
                });
            }
        }
    });
    ui.add_space(8.0);
}

fn activity_status(status: &str, lang: &str) -> &'static str {
    tr(
        lang,
        match status {
            "completed" | "complete" | "done" => "review_activity_completed",
            "invalid_references" => "review_activity_invalid_references",
            "failed" => "review_activity_failed",
            "skipped" => "review_activity_skipped",
            "queued" => "review_activity_queued",
            "running" => "review_activity_running",
            "partial" => "review_report_partial",
            _ => "review_phase_unknown",
        },
    )
}

fn activity_row(ui: &mut Ui, activity: &ReviewRoleResult, lang: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.strong(&activity.role);
        ui.monospace(&activity.agent_id);
        badge(
            ui,
            activity_status(&activity.status, lang),
            ui.visuals().weak_text_color(),
        );
        ui.weak(trf(lang, "review_wave", &[&activity.wave.to_string()]));
    });
    if !activity.focus.is_empty() {
        ui.add(egui::Label::new(&activity.focus).wrap());
    }
    if !activity.summary.is_empty() {
        ui.add(egui::Label::new(&activity.summary).wrap());
    }
    ui.weak(trf(
        lang,
        "review_hunks_count",
        &[&activity.hunk_ids.len().to_string()],
    ));
    if let Some(error) = &activity.error {
        inline_error(ui, error);
    }
    ui.separator();
}

fn agent_record_row(app: &mut EguiApp, ui: &mut Ui, agent: &AgentRecord, lang: &str) {
    let status = match agent.status {
        AgentStatus::Completed => "completed",
        AgentStatus::InvalidReferences => "invalid_references",
        AgentStatus::Failed => "failed",
        AgentStatus::Skipped => "skipped",
    };
    ui.horizontal_wrapped(|ui| {
        ui.strong(&agent.role);
        ui.monospace(&agent.id);
        badge(
            ui,
            activity_status(status, lang),
            ui.visuals().weak_text_color(),
        );
        ui.weak(trf(lang, "review_round", &[&agent.round.to_string()]));
    });
    if !agent.focus.is_empty() {
        ui.add(egui::Label::new(&agent.focus).wrap());
    }
    if !agent.summary.is_empty() {
        markdown(app, ui, &agent.summary);
    }
    ui.horizontal_wrapped(|ui| {
        ui.weak(trf(
            lang,
            "review_hunks_count",
            &[&agent.hunk_ids.len().to_string()],
        ));
        if agent.coverage_fill {
            ui.weak(tr(lang, "review_coverage_followup"));
        }
    });
    if let Some(error) = &agent.error {
        inline_error(ui, error);
    }
    ui.separator();
}

fn orchestration_section(app: &mut EguiApp, ui: &mut Ui, review: &ReviewProps, lang: &str) {
    let Some(report) = &review.report else {
        return;
    };
    section(ui, |ui| {
        let orchestration = &report.orchestration;
        egui::CollapsingHeader::new(tr(lang, "review_orchestration_title"))
            .id_salt("review-orchestration")
            .default_open(false)
            .show(ui, |ui| {
                ui.weak(format!(
                    "{} · {}",
                    trf(
                        lang,
                        "review_calls",
                        &[
                            &orchestration.calls_used.to_string(),
                            &orchestration.max_calls.to_string(),
                        ],
                    ),
                    trf(
                        lang,
                        "review_rounds_count",
                        &[&orchestration.rounds.len().to_string()],
                    )
                ));
                for warning in &orchestration.warnings {
                    ui.colored_label(Color32::from_rgb(191, 135, 0), warning);
                }
                for agent in &orchestration.agents {
                    agent_record_row(app, ui, agent, lang);
                }
            });
    });
    ui.add_space(8.0);
}

fn legacy_score_content(ui: &mut Ui, review: &ReviewProps, current_head: &str, lang: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.label(
            RichText::new(quality_score_text(review.score))
                .size(24.0)
                .strong()
                .color(score_tint(
                    score_tone(review.score.map(|score| score as f64)),
                    ui.visuals().dark_mode,
                )),
        );
        ui.weak("/10");
        ui.vertical(|ui| {
            ui.weak(tr(lang, "review_score_label"));
            ui.strong(if review.size_line.is_empty() {
                tr(lang, "structured_review")
            } else {
                &review.size_line
            });
            ui.weak(format!(
                "{} · {}",
                if review.reviewed_at.is_empty() {
                    tr(lang, "not_recorded")
                } else {
                    &review.reviewed_at
                },
                if review.scoring_version.is_empty() {
                    tr(lang, "standard_scoring")
                } else {
                    &review.scoring_version
                }
            ));
        });
    });
    ui.weak(format!(
        "Head {}",
        if review.head_sha.is_empty() {
            "unknown"
        } else {
            &review.head_sha
        }
    ));
    for label in quality_provenance_labels(
        &review.scoring_version,
        &review.head_sha,
        current_head,
        lang,
    ) {
        ui.weak(format!("· {label}"));
    }
    if !review.dimensions.is_empty() {
        ui.add_space(6.0);
        ui.strong(quality_dimensions_title(lang));
        for (label, score) in &review.dimensions {
            ui.horizontal_wrapped(|ui| {
                ui.label(quality_dimension_label(label, lang));
                ui.weak(score.to_string());
            });
            progress_bar(
                ui,
                (*score / 10.0).clamp(0.0, 1.0),
                score_color(*score as f64, ui.visuals().dark_mode),
                6.0,
            );
        }
    }
}

fn legacy_score_section(ui: &mut Ui, review: &ReviewProps, current_head: &str, lang: &str) {
    if review.score.is_none()
        && review.dimensions.is_empty()
        && review.size_line.is_empty()
        && review.scoring_version.is_empty()
    {
        return;
    }
    section(ui, |ui| {
        egui::CollapsingHeader::new(tr(lang, "review_legacy_score_title"))
            .id_salt("review-legacy-score")
            .default_open(false)
            .show(ui, |ui| {
                legacy_score_content(ui, review, current_head, lang)
            });
    });
    ui.add_space(8.0);
}

fn legacy_report_fallback(
    app: &mut EguiApp,
    ui: &mut Ui,
    review: &ReviewProps,
    current_head: &str,
    lang: &str,
) {
    if !review.has {
        let running = review
            .run
            .as_ref()
            .is_some_and(|run| matches!(run.status.as_str(), "queued" | "running"));
        empty_state(
            ui,
            if running {
                tr(lang, "review_running")
            } else {
                tr(lang, "review_empty_title")
            },
            if running {
                tr(lang, "review_running_empty_hint")
            } else {
                tr(lang, "review_empty_hint")
            },
        );
        ui.add_space(8.0);
        return;
    }
    section(ui, |ui| {
        section_heading(ui, tr(lang, "review_legacy_report_title"), None);
        badge(
            ui,
            tr(lang, "review_previous_read_only"),
            ui.visuals().weak_text_color(),
        );
        ui.add_space(5.0);
        legacy_score_content(ui, review, current_head, lang);
        ui.separator();
        if review.summary.is_empty() {
            ui.weak(tr(lang, "no_summary"));
        } else {
            markdown(app, ui, &review.summary);
        }
        if !review.flagged.is_empty() {
            ui.separator();
            ui.strong(tr(lang, "review_flagged_title"));
            for flag in &review.flagged {
                ui.weak(format!("• {flag}"));
            }
        }
        if !review.comments.is_empty() {
            ui.separator();
            section_heading(
                ui,
                tr(lang, "review_comments_title"),
                Some(review.comments.len().to_string()),
            );
            for comment in &review.comments {
                ui.horizontal_wrapped(|ui| {
                    ui.colored_label(
                        severity_color(&comment.severity, ui.visuals().dark_mode),
                        &comment.severity,
                    );
                    ui.weak(&comment.category);
                    ui.monospace(&comment.location);
                });
                markdown(app, ui, &comment.content);
            }
        } else {
            ui.colored_label(
                kind_color(LineKind::Add, ui.visuals().dark_mode),
                tr(lang, "no_actionable_comments"),
            );
        }
    });
    ui.add_space(8.0);
}

fn message_status(message: &ReviewMessage, lang: &str) -> &'static str {
    let status = if message.role == "assistant" {
        message
            .response
            .as_ref()
            .and_then(|response| response["status"].as_str())
            .unwrap_or(&message.status)
    } else {
        &message.status
    };
    let key = match status {
        "queued" => "review_message_queued",
        "running" => "review_message_running",
        "draft" => "review_message_draft",
        "failed" => "review_message_failed",
        "partial" => "review_message_partial",
        _ => return "",
    };
    tr(lang, key)
}

fn participant_role<'a>(review: &'a ReviewProps, id: &'a str) -> &'a str {
    review
        .activity
        .iter()
        .find(|agent| agent.agent_id == id)
        .map(|agent| agent.role.as_str())
        .or_else(|| {
            review.report.as_ref().and_then(|report| {
                report
                    .orchestration
                    .agents
                    .iter()
                    .find(|agent| agent.id == id)
                    .map(|agent| agent.role.as_str())
            })
        })
        .unwrap_or(id)
}

fn response_citations(message: &ReviewMessage) -> Vec<SourceCitation> {
    message
        .response
        .as_ref()
        .and_then(|response| serde_json::from_value(response["citations"].clone()).ok())
        .unwrap_or_default()
}

fn discussion_view(
    app: &mut EguiApp,
    ui: &mut Ui,
    review: &ReviewProps,
    panel_status: &str,
    current_head: &str,
    lang: &str,
) {
    section(ui, |ui| {
        section_heading(
            ui,
            tr(
                lang,
                if review.run.is_some() {
                    "review_discussion_title"
                } else {
                    "review_requirements_title"
                },
            ),
            Some(review.discussion.len().to_string()),
        );
        if review.discussion.is_empty() && review.run.is_some() {
            ui.weak(tr(lang, "review_discussion_empty"));
        }
        for message in &review.discussion {
            egui::Frame::new()
                .fill(if message.role == "user" {
                    ui.visuals().faint_bg_color
                } else {
                    ui.visuals().extreme_bg_color
                })
                .corner_radius(6.0)
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(tr(
                            lang,
                            if message.role == "user" {
                                "review_message_you"
                            } else {
                                "review_message_team"
                            },
                        ));
                        if message_pending(message) {
                            ui.spinner();
                        }
                        let status = message_status(message, lang);
                        if !status.is_empty() {
                            ui.weak(status);
                        }
                        ui.weak(&message.created_at);
                        if matches!(message.status.as_str(), "failed" | "draft")
                            && let Some(request) = message.interaction()
                        {
                            let enabled = !review.read_only;
                            if ui
                                .add_enabled(enabled, egui::Button::new(tr(lang, "retry")).small())
                                .clicked()
                            {
                                app.retry_review_interaction(request);
                            }
                        }
                    });
                    if let Some(anchor) = &message.anchor {
                        ui.horizontal_wrapped(|ui| {
                            if let Some(finding) = &anchor.finding_id {
                                badge(ui, finding, ui.visuals().weak_text_color());
                            }
                            if let Some(hunk) = &anchor.hunk_id {
                                badge(ui, hunk, ui.visuals().weak_text_color());
                            }
                        });
                    }
                    markdown(app, ui, &message.content);
                    if message.role == "assistant" {
                        let participants = message
                            .response
                            .as_ref()
                            .and_then(|response| response["participant_ids"].as_array())
                            .into_iter()
                            .flatten()
                            .filter_map(|id| id.as_str())
                            .collect::<Vec<_>>();
                        if !participants.is_empty() {
                            ui.horizontal_wrapped(|ui| {
                                for id in participants {
                                    badge(
                                        ui,
                                        participant_role(review, id),
                                        ui.visuals().weak_text_color(),
                                    );
                                }
                            });
                        }
                        for (index, citation) in response_citations(message).iter().enumerate() {
                            citation_view(
                                app,
                                ui,
                                citation,
                                None,
                                review.report.as_ref().is_some_and(|report| {
                                    can_anchor_report(review, report, current_head)
                                }),
                                lang,
                                &format!("discussion-{}-{index}", message.id),
                            );
                        }
                    }
                    if let Some(error) = &message.error {
                        inline_error(ui, error);
                    }
                });
            ui.add_space(6.0);
        }
        ui.separator();
        review_composer(app, ui, review, panel_status, lang);
        if review
            .run
            .as_ref()
            .is_some_and(|run| run.status == "partial")
        {
            ui.add_space(5.0);
            ui.weak(tr(lang, "review_partial_note"));
        }
    });
}

fn review_composer(
    app: &mut EguiApp,
    ui: &mut Ui,
    review: &ReviewProps,
    panel_status: &str,
    lang: &str,
) {
    let Some(key) = app.review_draft_key() else {
        return;
    };
    let availability = composer_availability(review, panel_status);
    let draft = app.review_ui.draft(&key);
    if !draft.anchor.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.weak(tr(lang, "review_anchor_current"));
            if let Some(finding) = &draft.anchor.finding_id {
                badge(ui, finding, ui.visuals().weak_text_color());
            }
            if let Some(hunk) = &draft.anchor.hunk_id {
                badge(ui, hunk, ui.visuals().weak_text_color());
            }
            if ui.small_button(tr(lang, "review_anchor_clear")).clicked() {
                app.set_review_anchor(ReviewAnchor::default());
            }
        });
    }
    let mut text = draft.text.clone();
    let hint = if review.run.is_none() {
        tr(lang, "review_input_no_run")
    } else {
        tr(lang, "review_input_followup")
    };
    ui.strong(tr(
        lang,
        if review.run.is_none() {
            "review_requirements_label"
        } else {
            "review_continuous_feedback_label"
        },
    ));
    let response = ui.add(
        egui::TextEdit::multiline(&mut text)
            .id_salt("review-natural-language-input")
            .hint_text(hint)
            .desired_rows(4)
            .desired_width(ui.available_width()),
    );
    if response.changed() {
        app.set_review_draft_text(text.chars().take(16_000).collect());
    }
    let shortcut = ui.input(|input| {
        input
            .key_pressed(Key::Enter)
            .then_some((Key::Enter, input.modifiers))
    });
    let submit_from_keyboard = shortcut
        .is_some_and(|(key, modifiers)| submit_shortcut(response.has_focus(), key, modifiers));
    let text_empty = app
        .review_draft_key()
        .is_none_or(|key| app.review_ui.draft(&key).text.trim().is_empty());
    let can_submit = availability == ComposerAvailability::Ready && !text_empty;
    ui.horizontal_wrapped(|ui| {
        if matches!(
            availability,
            ComposerAvailability::ReadOnly | ComposerAvailability::ReportRequired
        ) {
            let retry_label = tr(
                lang,
                if availability == ComposerAvailability::ReadOnly {
                    "review_current_head"
                } else {
                    "review_retry"
                },
            );
            if ui.button(retry_label).clicked() {
                app.start_standard_review();
            }
        }
        let label = if availability == ComposerAvailability::Running {
            tr(lang, "review_agents_working")
        } else if review.run.is_none() {
            tr(lang, "review_send_start")
        } else {
            tr(lang, "review_send_feedback")
        };
        if ui
            .add_enabled(can_submit, egui::Button::new(label))
            .clicked()
            || submit_from_keyboard && can_submit
        {
            app.send_current_review_interaction();
        }
        ui.weak(tr(lang, "review_send_shortcut"));
    });
    let hint = match availability {
        ComposerAvailability::Ready => "",
        ComposerAvailability::ReadOnly => tr(lang, "review_composer_read_only"),
        ComposerAvailability::Running => tr(lang, "review_composer_running"),
        ComposerAvailability::ReportRequired => tr(lang, "review_composer_report_required"),
    };
    if !hint.is_empty() {
        ui.weak(hint);
    }
    let error = app.review_ui.draft(&key).error;
    if !error.is_empty() {
        inline_error(ui, &error);
    }
}

pub(crate) fn review_tab(app: &mut EguiApp, ui: &mut Ui, review: &ReviewProps, lang: &str) {
    let (panel_status, progress, current_head) = app
        .panel
        .as_ref()
        .map(|panel| {
            (
                panel.review_status.clone(),
                panel.review_progress.clone(),
                panel.head_sha.clone(),
            )
        })
        .unwrap_or_default();
    activity_section(app, ui, review, &panel_status, &progress, lang);
    if let Some(report) = &review.report {
        verdict_section(app, ui, review, report, &current_head, lang);
        changes_section(app, ui, review, report, &current_head, lang);
        findings_section(app, ui, review, report, &current_head, lang);
        validation_coverage_section(app, ui, review, report, &current_head, lang);
        orchestration_section(app, ui, review, lang);
        legacy_score_section(ui, review, &current_head, lang);
    } else {
        legacy_report_fallback(app, ui, review, &current_head, lang);
    }
    discussion_view(app, ui, review, &panel_status, &current_head, lang);
}

#[cfg(test)]
mod tests {
    use super::*;
    use pr_desk_rs::review::report::{CoverageReport, OrchestrationReport, ValidationReport};
    use pr_desk_rs::review::store::{ReviewBundle, ReviewProjection, ReviewRunSummary};

    fn report() -> ReviewReport {
        ReviewReport {
            schema_version: 2,
            snapshot_id: "snapshot-old".into(),
            repo: "o/r".into(),
            number: 7,
            base_sha: "base".into(),
            head_sha: "head".into(),
            captured_at: "2026-01-01T00:00:00Z".into(),
            status: ReviewStatus::Complete,
            verdict: ReviewVerdict::Ready,
            summary: "Previous **report**".into(),
            change_guide: vec![],
            findings: vec![],
            validation: ValidationReport {
                status: ValidationStatus::Inspected,
                checks: vec![],
                note: String::new(),
            },
            coverage: CoverageReport {
                total_hunks: 1,
                covered_hunks: 1,
                percent: 100.0,
                uncovered_hunk_ids: vec![],
                files: vec![],
                excluded_files: vec![],
            },
            orchestration: OrchestrationReport {
                calls_used: 1,
                max_calls: 8,
                rounds: vec![],
                agents: vec![],
                warnings: vec![],
            },
            dimensions: serde_json::json!({"readability": 8}),
            score: Some(8.0),
        }
    }

    fn run(id: &str, snapshot_id: &str, status: &str) -> ReviewRunSummary {
        ReviewRunSummary {
            id: id.into(),
            repo: "o/r".into(),
            number: 7,
            head_sha: "head".into(),
            base_sha: "base".into(),
            snapshot_id: snapshot_id.into(),
            diff_hash: String::new(),
            status: status.into(),
            phase: "planning".into(),
            agent_id: Some("coordinator".into()),
            instructions: String::new(),
            error: None,
            created_at: String::new(),
            started_at: None,
            finished_at: None,
            updated_at: String::new(),
        }
    }

    #[test]
    fn drafts_are_isolated_by_profile_pr_run_and_head() {
        let base = ReviewDraftKey {
            profile: "local".into(),
            repo: "o/r".into(),
            number: 7,
            run_id: "run-a".into(),
            head_sha: "head-a".into(),
        };
        let mut state = ReviewUiState::default();
        state.draft_mut(&base).text = "keep this draft".into();
        for changed in [
            ReviewDraftKey {
                profile: "other".into(),
                ..base.clone()
            },
            ReviewDraftKey {
                repo: "o/other".into(),
                ..base.clone()
            },
            ReviewDraftKey {
                number: 8,
                ..base.clone()
            },
            ReviewDraftKey {
                run_id: "run-b".into(),
                ..base.clone()
            },
            ReviewDraftKey {
                head_sha: "head-b".into(),
                ..base.clone()
            },
        ] {
            assert!(state.draft(&changed).text.is_empty());
        }
        assert_eq!(state.draft(&base).text, "keep this draft");
    }

    #[test]
    fn same_snapshot_new_run_keeps_previous_report_identity_and_disables_anchors() {
        let old = report();
        let old_run = run("run-old", "snapshot-old", "complete");
        let previous = ReviewProps {
            has: true,
            run: Some(old_run.clone()),
            report_run_id: Some(old_run.id.clone()),
            report: Some(old.clone()),
            ..ReviewProps::default()
        };
        let legacy = serde_json::to_value(&old).unwrap();
        let bundle = ReviewBundle {
            run: Some(run("run-new", "snapshot-old", "running")),
            report: None,
            activity: vec![],
            messages: vec![],
            stale: false,
            read_only: false,
        };
        let props = desktop_review_props(
            Some(&legacy),
            Some(ReviewProjection {
                bundle: bundle.clone(),
                report_run_id: None,
            }),
            "en",
            Some(&previous),
        );
        assert_eq!(props.run.as_ref().unwrap().id, "run-new");
        assert_eq!(props.report.as_ref().unwrap().snapshot_id, "snapshot-old");
        assert_eq!(props.report_run_id.as_deref(), Some("run-old"));
        assert!(previous_report(&props));
        assert!(report_read_only(
            &props,
            props.report.as_ref().unwrap(),
            "head"
        ));
        assert!(!can_anchor_report(
            &props,
            props.report.as_ref().unwrap(),
            "head"
        ));

        let mut current = props.clone();
        current.report_run_id = Some("run-new".into());
        assert!(!previous_report(&current));
        assert!(can_anchor_report(
            &current,
            current.report.as_ref().unwrap(),
            "head"
        ));

        let without_previous = desktop_review_props(
            Some(&legacy),
            Some(ReviewProjection {
                bundle,
                report_run_id: None,
            }),
            "en",
            None,
        );
        assert!(without_previous.report.is_none());
        assert_eq!(without_previous.summary, "Previous **report**");
        assert_eq!(without_previous.score, Some(8.0));
    }

    #[test]
    fn composer_guards_pending_stale_and_missing_current_report() {
        let current = report();
        let ready = ReviewProps {
            has: true,
            run: Some(run("run", "snapshot-old", "complete")),
            report_run_id: Some("run".into()),
            report: Some(current),
            ..ReviewProps::default()
        };
        assert_eq!(
            composer_availability(&ready, "done"),
            ComposerAvailability::Ready
        );
        let mut pending = ready.clone();
        pending.discussion.push(ReviewMessage {
            id: 1,
            run_id: Some("run".into()),
            repo: "o/r".into(),
            number: 7,
            client_id: Some("client".into()),
            role: "user".into(),
            content: "question".into(),
            anchor: None,
            status: "queued".into(),
            draft: None,
            response: None,
            error: None,
            created_at: String::new(),
            updated_at: String::new(),
        });
        assert_eq!(
            composer_availability(&pending, "done"),
            ComposerAvailability::Running
        );
        let mut stale = ready.clone();
        stale.read_only = true;
        assert_eq!(
            composer_availability(&stale, "done"),
            ComposerAvailability::ReadOnly
        );
        let previous = ReviewProps {
            run: Some(run("run-new", "snapshot-old", "complete")),
            ..ready
        };
        assert_eq!(
            composer_availability(&previous, "done"),
            ComposerAvailability::ReportRequired
        );
        let no_run = ReviewProps::default();
        assert_eq!(
            composer_availability(&no_run, ""),
            ComposerAvailability::Ready
        );
    }

    #[test]
    fn ctrl_or_cmd_enter_requires_focus_and_never_plain_enter() {
        for modifiers in [
            Modifiers {
                command: true,
                ..Modifiers::NONE
            },
            Modifiers {
                ctrl: true,
                ..Modifiers::NONE
            },
        ] {
            assert!(submit_shortcut(true, Key::Enter, modifiers));
            assert!(!submit_shortcut(false, Key::Enter, modifiers));
            assert!(!submit_shortcut(true, Key::A, modifiers));
        }
        assert!(!submit_shortcut(true, Key::Enter, Modifiers::NONE));
    }

    #[test]
    fn assistant_response_exposes_roles_and_real_citations_without_raw_json() {
        let mut review = ReviewProps::default();
        review.activity.push(ReviewRoleResult {
            run_id: "run".into(),
            agent_id: "security-1".into(),
            role: "Security reviewer".into(),
            focus: String::new(),
            wave: 1,
            hunk_ids: vec!["h0001".into()],
            status: "completed".into(),
            summary: String::new(),
            result: Value::Null,
            error: None,
            created_at: String::new(),
            finished_at: None,
        });
        let message = ReviewMessage {
            id: 9,
            run_id: Some("run".into()),
            repo: "o/r".into(),
            number: 7,
            client_id: None,
            role: "assistant".into(),
            content: "Use the guard.".into(),
            anchor: None,
            status: "complete".into(),
            draft: None,
            response: Some(serde_json::json!({
                "participant_ids": ["security-1"],
                "citations": [{
                    "hunk_id": "h0001", "path": "src/lib.rs", "side": "new",
                    "start_line": 42, "end_line": 42, "excerpt": "42 | +guard();"
                }]
            })),
            error: None,
            created_at: String::new(),
            updated_at: String::new(),
        };
        assert_eq!(participant_role(&review, "security-1"), "Security reviewer");
        let citations = response_citations(&message);
        assert_eq!(citations.len(), 1);
        assert_eq!(citation_location(&citations[0]), "src/lib.rs:42");
        assert_eq!(citation_lines(&citations[0])[0].0, LineKind::Add);
        assert_eq!(message_status(&message, "en"), "");
    }

    #[test]
    fn shared_web_fixture_drives_partial_stale_activity_and_discussion_semantics() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../webui/src/test/fixtures/workbench-detail.json"
        ))
        .unwrap();
        let review: ReviewProps = serde_json::from_value(fixture["review"].clone()).unwrap();
        let run = review.run.as_ref().unwrap();
        let report = review.report.as_ref().unwrap();
        assert_eq!(run.status, "partial");
        assert_eq!(report.verdict, ReviewVerdict::NeedsChanges);
        assert_eq!(report.status, ReviewStatus::Partial);
        assert_eq!(review.activity.len(), 2);
        assert_eq!(review.activity[1].status, "invalid_references");
        assert_eq!(review.discussion.len(), 2);
        assert!(review.stale && review.read_only);
        assert!(report_read_only(
            &review,
            report,
            fixture["head_sha"].as_str().unwrap()
        ));
        assert_eq!(
            composer_availability(&review, fixture["review_status"].as_str().unwrap()),
            ComposerAvailability::ReadOnly
        );
        let assistant = review
            .discussion
            .iter()
            .find(|message| message.role == "assistant")
            .unwrap();
        assert!(!response_citations(assistant).is_empty());
        assert_eq!(assistant.status, "complete");
        assert_eq!(
            assistant
                .response
                .as_ref()
                .and_then(|response| response["status"].as_str()),
            Some("partial")
        );
        assert_eq!(message_status(assistant, "en"), "Partial response");
    }

    #[test]
    fn citations_keep_real_lines_and_diff_kinds() {
        let citation = SourceCitation {
            hunk_id: "h0001".into(),
            path: "src/lib.rs".into(),
            side: LineSide::New,
            start_line: 41,
            end_line: 43,
            excerpt: "41 |  context\n42 | +added\n43 | -removed".into(),
        };
        assert_eq!(citation_location(&citation), "src/lib.rs:41-43");
        let lines = citation_lines(&citation);
        assert_eq!(
            lines.iter().map(|line| line.2).collect::<Vec<_>>(),
            [41, 42, 43]
        );
        assert_eq!(
            lines.iter().map(|line| line.0).collect::<Vec<_>>(),
            [LineKind::Ctx, LineKind::Add, LineKind::Del]
        );
    }

    #[test]
    fn dynamic_phases_and_validation_have_localized_labels() {
        for lang in ["zh", "en"] {
            for phase in [
                "queued",
                "planning",
                "wave_1",
                "wave_2",
                "validating",
                "discussion_route",
                "discussion",
                "complete",
                "failed",
                "interrupted",
                "future",
            ] {
                assert_ne!(phase_label(phase, lang), "review_phase_unknown");
                assert!(!phase_label(phase, lang).starts_with("review_phase_"));
            }
            for status in [
                ValidationStatus::Inspected,
                ValidationStatus::Partial,
                ValidationStatus::NotRun,
                ValidationStatus::Failed,
            ] {
                assert!(!validation_label(status, lang).starts_with("review_validation_"));
            }
        }
    }
}
