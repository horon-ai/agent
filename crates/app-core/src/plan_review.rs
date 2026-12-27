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
    const VERIFY_WORDS: &[&str] = &[
        "test",
        "verify",
        "check",
        "build",
        "lint",
        "테스트",
        "시험",
        "검증",
        "확인",
        "빌드",
        "린트",
        "テスト",
        "検証",
        "確認",
        "ビルド",
        "リント",
        "测试",
        "验证",
        "检查",
        "构建",
        "校验",
        "prueba",
        "pruebas",
        "verificar",
        "comprobar",
        "compilar",
    ];
    if !VERIFY_WORDS.iter().any(|word| lower.contains(word)) {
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
        let detail = localized_finding_detail(finding, lang);
        if writeln!(text, "- [{label}] {}: {detail}", finding.code).is_err() {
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

fn localized_finding_detail(finding: &Finding, lang: Language) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    if lang == Language::En {
        return Cow::Borrowed(finding.detail.as_str());
    }
    match finding.code {
        "no_files" => Cow::Borrowed(match lang {
            Language::Ko => "계획에 변경할 파일이 하나도 적혀 있지 않습니다",
            Language::Jp => "変更対象のファイルが1件も挙げられていません",
            Language::Zh => "计划未列出任何要修改的文件",
            Language::Es => "el plan no enumera ningún archivo que pretenda modificar",
            Language::En => finding.detail.as_str(),
        }),
        "path_outside_workspace" => {
            if let Some(file) = finding
                .detail
                .strip_suffix(" is absolute or climbs out of the workspace")
            {
                Cow::Owned(match lang {
                    Language::Ko => format!("{file} 경로가 절대 경로이거나 작업 폴더 바깥으로 벗어납니다"),
                    Language::Jp => format!("{file} は絶対パスかワークスペース外を参照しています"),
                    Language::Zh => format!("{file} 是绝对路径或超出了工作区范围"),
                    Language::Es => format!("{file} es una ruta absoluta o sale del espacio de trabajo"),
                    Language::En => finding.detail.clone(),
                })
            } else {
                Cow::Borrowed(finding.detail.as_str())
            }
        }
        "duplicate_file" => {
            if let Some(file) = finding.detail.strip_suffix(" is listed more than once") {
                Cow::Owned(match lang {
                    Language::Ko => format!("{file} 경로가 두 번 이상 중복 기재되어 있습니다"),
                    Language::Jp => format!("{file} が複数回記載されています"),
                    Language::Zh => format!("{file} 被重复列出了多次"),
                    Language::Es => format!("{file} aparece listado más de una vez"),
                    Language::En => finding.detail.clone(),
                })
            } else {
                Cow::Borrowed(finding.detail.as_str())
            }
        }
        "no_verification" => Cow::Borrowed(match lang {
            Language::Ko => "작업 완료를 확인할 테스트, 검증 또는 빌드 단계가 본문에 없습니다",
            Language::Jp => "完了を確認するテスト・検証・ビルド手順が本文に記載されていません",
            Language::Zh => "计划正文未说明用于确认完成的测试、验证或构建步骤",
            Language::Es => "el texto no indica ninguna prueba, verificación o compilación para confirmar el trabajo",
            Language::En => finding.detail.as_str(),
        }),
        "long_plan" => Cow::Owned(match lang {
            Language::Ko => format!("계획 길이가 {LONG_PLAN_CHARS}자를 넘어 한 번에 검토하기 어렵습니다"),
            Language::Jp => format!("プランが {LONG_PLAN_CHARS} 文字を超えており一度に確認しにくいです"),
            Language::Zh => format!("计划超过 {LONG_PLAN_CHARS} 个字符，难以一次性审查"),
            Language::Es => {
                format!("el plan supera los {LONG_PLAN_CHARS} caracteres y resulta difícil de revisar de una vez")
            }
            Language::En => finding.detail.clone(),
        }),
        _ => Cow::Borrowed(finding.detail.as_str()),
    }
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
