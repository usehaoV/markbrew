use std::collections::BTreeSet;

use crate::error::CoreError;
use crate::ir::{
    HiddenAction, HiddenBasis, HiddenFinding, HiddenKind, HiddenPolicy, HiddenSummary,
};
use crate::limits::Limits;
use crate::transform::redact::redact_sensitive_data;

pub const MAX_HIDDEN_LOCATION_CHARS: usize = 120;

/// 按字符边界安全截断位置元数据，避免切坏多字节 UTF-8 字符。
#[must_use]
pub fn sanitize_location(raw: &str) -> String {
    raw.trim().chars().take(MAX_HIDDEN_LOCATION_CHARS).collect()
}

/// 准备隐藏预览文本：若开启脱敏则先执行 `redact_sensitive_data`，再按单条与总量预算安全截断。
pub fn prepare_preview(
    raw: &str,
    redact: bool,
    limits: &Limits,
    remaining_budget: &mut usize,
) -> Option<String> {
    if raw.is_empty() || *remaining_budget == 0 || limits.max_hidden_preview_chars == 0 {
        return None;
    }

    let safe_text = if redact {
        redact_sensitive_data(raw).0
    } else {
        raw.to_string()
    };

    let cap = limits.max_hidden_preview_chars.min(*remaining_budget);
    let clipped: String = safe_text.chars().take(cap).collect();
    let used = clipped.chars().count();
    if used == 0 {
        return None;
    }

    *remaining_budget = remaining_budget.saturating_sub(used);
    Some(clipped)
}

/// 汇总解析器上报的隐藏发现，执行明细上限截断与分项 omitted 对账闭合，并在需要时强制脱敏预览。
#[must_use]
pub fn summarize_hidden(
    findings: Vec<HiddenFinding>,
    policy: HiddenPolicy,
    redact_preview: bool,
    limits: &Limits,
) -> Option<HiddenSummary> {
    if findings.is_empty() {
        return None;
    }

    let mut spec_detected_items = 0usize;
    let mut spec_detected_chars = 0usize;
    let mut heuristic_detected_items = 0usize;
    let mut isolated_items = 0usize;
    let mut isolated_chars = 0usize;
    let mut kept_suspect_items = 0usize;
    let mut omitted_isolated_items = 0usize;
    let mut omitted_isolated_chars = 0usize;
    let mut omitted_suspect_items = 0usize;
    let mut omitted_suspect_chars = 0usize;
    let mut findings_truncated = false;
    let mut audit_only = false;

    let mut remaining_preview_budget = limits.max_hidden_preview_total_chars;
    let mut kept_findings = Vec::with_capacity(findings.len().min(limits.max_hidden_findings));

    for mut finding in findings {
        if finding.action == HiddenAction::KeptSuspect
            && (finding.kind == HiddenKind::PdfInvisibleMode
                || (finding.kind == HiddenKind::WhiteFontText && policy == HiddenPolicy::Strict))
        {
            audit_only = true;
        }

        match finding.basis {
            HiddenBasis::SpecRule => {
                spec_detected_items = spec_detected_items.saturating_add(finding.count);
                spec_detected_chars = spec_detected_chars.saturating_add(finding.char_count);
            }
            HiddenBasis::Heuristic => {
                heuristic_detected_items = heuristic_detected_items.saturating_add(finding.count);
            }
        }

        match finding.action {
            HiddenAction::Isolated => {
                isolated_items = isolated_items.saturating_add(finding.count);
                isolated_chars = isolated_chars.saturating_add(finding.char_count);
            }
            HiddenAction::KeptSuspect => {
                kept_suspect_items = kept_suspect_items.saturating_add(finding.count);
            }
            HiddenAction::Kept => {}
        }

        if kept_findings.len() < limits.max_hidden_findings {
            finding.location = sanitize_location(&finding.location);
            finding.preview = finding.preview.as_deref().and_then(|p| {
                prepare_preview(p, redact_preview, limits, &mut remaining_preview_budget)
            });
            kept_findings.push(finding);
        } else {
            findings_truncated = true;
            match finding.action {
                HiddenAction::Isolated => {
                    omitted_isolated_items = omitted_isolated_items.saturating_add(finding.count);
                    omitted_isolated_chars =
                        omitted_isolated_chars.saturating_add(finding.char_count);
                }
                HiddenAction::KeptSuspect => {
                    omitted_suspect_items = omitted_suspect_items.saturating_add(finding.count);
                    omitted_suspect_chars =
                        omitted_suspect_chars.saturating_add(finding.char_count);
                }
                HiddenAction::Kept => {}
            }
        }
    }

    Some(HiddenSummary {
        policy,
        spec_detected_items,
        spec_detected_chars,
        heuristic_detected_items,
        isolated_items,
        isolated_chars,
        kept_suspect_items,
        omitted_isolated_items,
        omitted_isolated_chars,
        omitted_suspect_items,
        omitted_suspect_chars,
        findings_truncated,
        body_filtering: audit_only.then(|| String::from("audit_only")),
        findings: kept_findings,
    })
}

/// 判定当前汇总在 `--fail-on-hidden` 下是否触发拦截（退出码 5）。
#[must_use]
pub fn should_fail_on_hidden(summary: &HiddenSummary, policy: HiddenPolicy) -> bool {
    match policy {
        HiddenPolicy::Strict => {
            summary.spec_detected_items > 0 || summary.heuristic_detected_items > 0
        }
        HiddenPolicy::Keep | HiddenPolicy::Isolate => summary.spec_detected_items > 0,
    }
}

/// 构造不含任何隐藏原文的 `CoreError::HiddenContentDetected`。
#[must_use]
pub fn build_hidden_blocked_error(summary: &HiddenSummary) -> CoreError {
    let kinds: BTreeSet<&'static str> = summary.findings.iter().map(|f| f.kind.as_str()).collect();
    let kind_list = if kinds.is_empty() {
        String::from("unknown")
    } else {
        kinds.into_iter().collect::<Vec<_>>().join(", ")
    };

    let msg = format!(
        "检测到规范隐藏项 {} 处、启发式可疑项 {} 处（类型：{kind_list}），已按策略阻止输出；使用 --hidden-policy isolate 隔离后重试。",
        summary.spec_detected_items, summary.heuristic_detected_items
    );

    CoreError::HiddenContentDetected {
        spec_count: summary.spec_detected_items,
        heuristic_count: summary.heuristic_detected_items,
        summary: msg,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summary_accounting_closes_exactly_when_findings_exceed_cap() {
        let mut raw = Vec::new();
        for i in 0..520usize {
            let is_spec = i % 2 == 0;
            raw.push(HiddenFinding {
                kind: if is_spec {
                    HiddenKind::HiddenRun
                } else {
                    HiddenKind::TinyFontText
                },
                basis: if is_spec {
                    HiddenBasis::SpecRule
                } else {
                    HiddenBasis::Heuristic
                },
                action: if is_spec {
                    HiddenAction::Isolated
                } else {
                    HiddenAction::KeptSuspect
                },
                count: 2,
                char_count: 10,
                location: format!("para {i}"),
                preview: None,
            });
        }

        let summary = summarize_hidden(raw, HiddenPolicy::Isolate, false, &Limits::default())
            .expect("summary should exist");
        assert!(summary.findings_truncated);
        assert_eq!(summary.findings.len(), 512);

        let kept_isolated_items: usize = summary
            .findings
            .iter()
            .filter(|f| f.action == HiddenAction::Isolated)
            .map(|f| f.count)
            .sum();
        let kept_isolated_chars: usize = summary
            .findings
            .iter()
            .filter(|f| f.action == HiddenAction::Isolated)
            .map(|f| f.char_count)
            .sum();
        let kept_suspect_in_list: usize = summary
            .findings
            .iter()
            .filter(|f| f.action == HiddenAction::KeptSuspect)
            .map(|f| f.count)
            .sum();

        assert_eq!(
            summary.isolated_items,
            kept_isolated_items + summary.omitted_isolated_items
        );
        assert_eq!(
            summary.isolated_chars,
            kept_isolated_chars + summary.omitted_isolated_chars
        );
        assert_eq!(
            summary.kept_suspect_items,
            kept_suspect_in_list + summary.omitted_suspect_items
        );
        assert_eq!(summary.omitted_isolated_items, 8);
        assert_eq!(summary.omitted_suspect_items, 8);
        assert_eq!(summary.omitted_isolated_chars, 40);
        assert_eq!(summary.omitted_suspect_chars, 40);
    }

    #[test]
    fn preview_is_redacted_and_budget_capped_when_redact_enabled() {
        let limits = Limits {
            max_hidden_preview_chars: 40,
            max_hidden_preview_total_chars: 50,
            ..Limits::default()
        };
        let findings = vec![
            HiddenFinding {
                kind: HiddenKind::HiddenRun,
                basis: HiddenBasis::SpecRule,
                action: HiddenAction::Isolated,
                count: 1,
                char_count: 35,
                location: String::from("p1"),
                preview: Some(String::from("contact secret@example.com now")),
            },
            HiddenFinding {
                kind: HiddenKind::HiddenRun,
                basis: HiddenBasis::SpecRule,
                action: HiddenAction::Isolated,
                count: 1,
                char_count: 35,
                location: String::from("p2"),
                preview: Some(String::from("second canary secret text here")),
            },
        ];

        let summary =
            summarize_hidden(findings, HiddenPolicy::Isolate, true, &limits).expect("summary");
        let p1 = summary.findings[0].preview.as_deref().expect("p1 preview");
        assert!(!p1.contains("secret@example.com"));
        assert!(p1.contains("[REDACTED:EMAIL]"));

        // 第二条受总预算 50 字符限制进一步截断
        let p2 = summary.findings[1].preview.as_deref().unwrap_or_default();
        assert!(p1.chars().count() + p2.chars().count() <= 50);
    }

    #[test]
    fn blocked_error_contains_counts_and_kinds_without_hidden_text() {
        let summary = summarize_hidden(
            vec![HiddenFinding {
                kind: HiddenKind::HiddenRow,
                basis: HiddenBasis::SpecRule,
                action: HiddenAction::Isolated,
                count: 3,
                char_count: 18,
                location: String::from("sheet Q3 rows 2-4"),
                preview: Some(String::from("CANARY_DO_NOT_LEAK")),
            }],
            HiddenPolicy::Isolate,
            false,
            &Limits::default(),
        )
        .expect("summary");

        let err = build_hidden_blocked_error(&summary);
        let msg = err.to_string();
        assert!(msg.contains("hidden_row"));
        assert!(msg.contains("3"));
        assert!(!msg.contains("CANARY_DO_NOT_LEAK"));
    }
}
