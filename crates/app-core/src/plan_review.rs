//! `/plan review`: a read-only review of the plan waiting for approval.
//!
//! The review is deterministic and local. It reads the submitted plan, sends no
//! model request and changes no state: the plan stays pending until the user (or
//! the configured approval policy) answers it. Every review names the revision
//! of the plan it looked at, so a verdict can be tied to exactly that text.
use horon_agent_tool_types::Language;
use sha2::{Digest, Sha256};

use crate::plan_mode::SubmittedPlan;

/// A plan longer than this is flagged because it is hard to review in one pass.
const LONG_PLAN_CHARS: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Something a reader should fix or confirm before approving.
    Concern,
    /// A heuristic observation that may not apply.
    Advisory,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub code: &'static str,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PlanReview {
    /// Hash prefix of the plan text and its file list: the same plan always
    /// gets the same revision, and any edit changes it.
    pub revision: String,
    pub findings: Vec<Finding>,
}

/// The revision label of a submitted plan.
pub fn revision(plan: &SubmittedPlan) -> String {
    let mut hasher = Sha256::new();
    hasher.update(plan.text.as_bytes());
    for file in &plan.files {
        hasher.update([0u8]);
        hasher.update(file.as_bytes());
    }
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = hasher.finalize();
    let mut out = String::with_capacity(12);
    for &byte in &digest[..6] {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub fn review(plan: &SubmittedPlan) -> PlanReview {
    let mut findings = Vec::new();
    let mut add = |severity, code, detail: String| findings.push(Finding { severity, code, detail });

    if plan.files.is_empty() {
        add(
            Severity::Concern,
            "no_files",
            "the plan lists no files it intends to touch".to_owned(),
        );
    }
    let mut seen = std::collections::BTreeSet::new();
    for file in &plan.files {
        if file.starts_with('/') || file.split(['/', '\\']).any(|part| part == "..") {
            add(
                Severity::Concern,
                "path_outside_workspace",
                format!("{file} is absolute or climbs out of the workspace"),
            );
        }
        if !seen.insert(file.as_str()) {
            add(
                Severity::Advisory,
                "duplicate_file",
                format!("{file} is listed more than once"),
            );
        }
    }
    let lower = plan.text.to_ascii_lowercase();
    if !["test", "verify", "check", "build", "lint"]
        .iter()
        .any(|word| lower.contains(word))
    {
        add(
            Severity::Advisory,
            "no_verification",
            "the text names no test, check or build step that would show the work is done".to_owned(),
        );
    }
    if plan.text.chars().count() > LONG_PLAN_CHARS {
        add(
            Severity::Advisory,
            "long_plan",
            format!("the plan is over {LONG_PLAN_CHARS} characters, which is hard to review at once"),
        );
    }
    PlanReview {
        revision: revision(plan),
        findings,
    }
}

pub fn render(review: &PlanReview) -> String {
    render_in(review, Language::En)
}

pub fn render_in(review: &PlanReview, lang: Language) -> String {
    use std::fmt::Write as _;

    let mut text = String::with_capacity(160 + review.findings.len() * 80);
    let header = match lang {
        Language::En => format!("Review of plan revision {}.", review.revision),
        Language::Ko => format!("계획 수정본 {} 검토 결과입니다.", review.revision),
        Language::Jp => format!("プラン改訂 {} のレビュー結果です。", review.revision),
        Language::Zh => format!("计划修订版 {} 的审查结果。", review.revision),
        Language::Es => format!("Revisión de la versión del plan {}.", review.revision),
    };
    if writeln!(text, "{header}").is_err() {
        return text;
    }
    if review.findings.is_empty() {
        text.push_str(match lang {
            Language::En => "No findings.\n",
            Language::Ko => "지적 사항이 없습니다.\n",
            Language::Jp => "指摘事項はありません。\n",
            Language::Zh => "未发现问题。\n",
            Language::Es => "Sin hallazgos.\n",
        });
    }
    for finding in &review.findings {
        let label = match (lang, finding.severity) {
            (Language::En, Severity::Concern) => "concern ",
            (Language::En, Severity::Advisory) => "advisory",
            (Language::Ko, Severity::Concern) => "주의",
            (Language::Ko, Severity::Advisory) => "권고",
            (Language::Jp, Severity::Concern) => "懸念",
            (Language::Jp, Severity::Advisory) => "助言",
            (Language::Zh, Severity::Concern) => "关注",
            (Language::Zh, Severity::Advisory) => "建议",
            (Language::Es, Severity::Concern) => "aviso",
            (Language::Es, Severity::Advisory) => "nota",
        };
        if writeln!(text, "- [{label}] {}: {}", finding.code, finding.detail).is_err() {
            return text;
        }
    }
    text.push_str(match lang {
        Language::En => {
            "\nThis review decided nothing. The plan is still waiting: use `/plan approve` or `/plan reject [reason]` once you have read it."
        }
        Language::Ko => {
            "\n이 검토는 승인을 결정하지 않습니다. 계획은 계속 대기 중입니다. 확인 후 `/plan approve` 또는 `/plan reject [사유]`를 실행하세요."
        }
        Language::Jp => {
            "\nこのレビューでは決定は行われません。プランは承認待ちのままです。確認後に `/plan approve` または `/plan reject [理由]` を実行してください。"
        }
        Language::Zh => "\n此次审查未做决定，计划仍在等待审批。阅读后请使用 `/plan approve` 或 `/plan reject [原因]`。",
        Language::Es => {
            "\nEsta revisión no decide nada. El plan sigue pendiente: usa `/plan approve` o `/plan reject [motivo]` tras leerlo."
        }
    });
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(text: &str, files: &[&str]) -> SubmittedPlan {
        SubmittedPlan {
            request_id: "req-1".to_owned(),
            text: text.to_owned(),
            files: files.iter().map(|file| (*file).to_owned()).collect(),
        }
    }

    #[test]
    fn a_sound_plan_has_no_findings_and_a_flawed_one_names_each_problem() {
        assert!(
            review(&plan("Edit the parser and run the tests.", &["src/parser.rs"]))
                .findings
                .is_empty()
        );
        let codes: Vec<_> = review(&plan(
            "Rewrite it.",
            &["../outside.rs", "/etc/x", "src/a.rs", "src/a.rs"],
        ))
        .findings
        .iter()
        .map(|finding| finding.code)
        .collect();
        assert_eq!(
            codes,
            [
                "path_outside_workspace",
                "path_outside_workspace",
                "duplicate_file",
                "no_verification"
            ]
        );
        let none: Vec<_> = review(&plan("Run the tests.", &[]))
            .findings
            .iter()
            .map(|f| f.code)
            .collect();
        assert_eq!(none, ["no_files"]);
    }
}
