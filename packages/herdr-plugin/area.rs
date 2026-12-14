//! Local Herdr area and title inference. No command execution or model calls.
use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;

const WINDOW: usize = 30;
const MARKERS: &[&str] = &[
    ".git",
    "package.json",
    "Cargo.toml",
    "go.mod",
    "pyproject.toml",
    "pubspec.yaml",
    "deno.json",
    "Package.swift",
    "build.gradle",
    "build.gradle.kts",
    "Gemfile",
    "composer.json",
    "mix.exs",
    "AGENTS.md",
];
const GENERIC: &[&str] = &[
    "src",
    "src-tauri",
    "lib",
    "app",
    "apps",
    "packages",
    "crates",
    "components",
    "test",
    "tests",
    "__tests__",
    "scripts",
    "public",
    "assets",
    "dist",
    "build",
    "bin",
    "internal",
    "pkg",
    "cmd",
];

pub(super) struct Area {
    cwd: PathBuf,
    home: Option<PathBuf>,
    recent: VecDeque<PathBuf>,
}

impl Area {
    pub(super) fn new(cwd: &Path) -> Self {
        Self {
            cwd: std::path::absolute(cwd).unwrap_or_else(|_| cwd.to_owned()),
            home: std::env::home_dir(),
            recent: VecDeque::new(),
        }
    }

    pub(super) fn prompt(&mut self, text: &str) {
        let mut paths = Vec::new();
        for token in visible(text)
            .split(|c: char| c.is_whitespace() || ",()<>\"'`".contains(c))
            .take(512)
        {
            let word = token.trim_start_matches('@').trim_end_matches(['.', ':', '!', '?']);
            if word.is_empty()
                || word.contains(['*', '[', '{'])
                || (word.starts_with('.') && !word.starts_with("./") && !word.starts_with("../"))
            {
                continue;
            }
            // Try the literal name first so Korean directory names survive.
            for candidate in [word, word.trim_end_matches(korean)] {
                if candidate.is_empty() {
                    continue;
                }
                let Some(path) = self.resolve(candidate, &self.cwd) else {
                    continue;
                };
                let explicit = candidate.contains('/') || candidate.starts_with('~');
                let exists = if explicit { path.exists() } else { path.is_dir() };
                if exists {
                    paths.push(path);
                    break;
                }
                if !word.ends_with(korean) {
                    break;
                }
            }
        }
        self.remember(paths);
    }

    pub(super) fn tool(&mut self, name: &str, input: &Value) {
        let mut paths = Vec::new();
        for key in ["path", "paths", "file", "files", "file_path", "move_to"] {
            let value = &input[key];
            let values = value.as_array().map_or(std::slice::from_ref(value), Vec::as_slice);
            for raw in values.iter().filter_map(Value::as_str).flat_map(|s| s.split(';')) {
                paths.extend(self.resolve(raw, &self.cwd));
            }
        }
        for text in [
            input.as_str(),
            input["input"].as_str(),
            input["patch_text"].as_str(),
            input["patch"].as_str(),
        ]
        .into_iter()
        .flatten()
        {
            paths.extend(
                text.lines()
                    .filter_map(patch_target)
                    .filter_map(|p| self.resolve(p, &self.cwd)),
            );
        }
        if name == "bash" {
            let cwd = input["cwd"].as_str().and_then(|s| self.resolve(s, &self.cwd));
            let base = cwd.as_deref().unwrap_or(&self.cwd);
            if let Some(command) = input["command"].as_str() {
                paths.extend(shell_targets(command).iter().filter_map(|p| self.resolve(p, base)));
            }
            if paths.is_empty() {
                paths.extend(cwd);
            }
        }
        self.remember(paths);
    }

    fn resolve(&self, raw: &str, base: &Path) -> Option<PathBuf> {
        let raw = raw.trim().trim_matches(['\'', '"', '`']);
        if raw.is_empty() || raw.starts_with(['!', '$']) || raw.contains("://") {
            return None;
        }
        let raw = raw.split_once('?').map_or(raw, |(path, _)| path);
        let raw = match raw.rsplit_once(':') {
            Some((path, selector))
                if !selector.contains('/')
                    && (selector
                        .trim_start_matches('-')
                        .starts_with(|c: char| c.is_ascii_digit())
                        || matches!(selector, "raw" | "conflicts" | "img")) =>
            {
                path
            }
            _ => raw,
        };
        if raw.is_empty() {
            return None;
        }
        let path = match Path::new(raw).strip_prefix("~") {
            Ok(tail) => self.home.as_ref()?.join(tail),
            Err(_) => base.join(raw),
        };
        // Resolve '..' before removing worktree components, including for new files.
        let mut clean = PathBuf::new();
        for part in path.components() {
            match part {
                Component::ParentDir => {
                    clean.pop();
                }
                Component::Normal(s) if s.to_string_lossy().contains(['*', '?', '[', '{']) => break,
                _ => clean.push(part),
            }
        }
        if let Some(home) = &self.home
            && let Ok(tail) = clean.strip_prefix(home)
            && [
                ".omp/agent/sessions",
                ".omp/agent/cache",
                ".horon",
                "Library/Caches",
                ".cache",
            ]
            .iter()
            .any(|p| tail.starts_with(p))
            && !(tail.starts_with(".horon/scratch") && clean.starts_with(&self.cwd))
        {
            return None;
        }
        // A project opened in a temporary directory can still supply evidence.
        if !clean.starts_with(&self.cwd)
            && ["/tmp", "/private", "/var", "/dev", "/proc", "/sys"]
                .iter()
                .any(|p| clean.starts_with(p))
        {
            return None;
        }
        Some(clean)
    }

    fn remember(&mut self, paths: Vec<PathBuf>) {
        let mut seen = std::collections::HashSet::new();
        for path in paths {
            let mut normalized = project_path(&path);
            // A new subproject can exist only on this branch. Keep its real
            // path when folding the worktree would lose the project marker.
            if normalized != path
                && path.ancestors().any(|dir| {
                    let original = project_path(dir);
                    original != dir && !original.exists() && MARKERS.iter().any(|marker| dir.join(marker).exists())
                })
            {
                normalized = path.clone();
            }
            if !seen.insert(normalized.clone()) {
                continue;
            }
            let file = path
                .metadata()
                .map_or_else(|_| path.extension().is_some(), |m| !m.is_dir());
            let mut dir = normalized;
            if file && path.file_name() == dir.file_name() {
                dir.pop();
            }
            if self.recent.len() == WINDOW {
                self.recent.pop_front();
            }
            self.recent.push_back(dir);
        }
    }

    pub(super) fn pick(&self) -> Option<PathBuf> {
        let mut counts = HashMap::new();
        for dir in &self.recent {
            for parent in dir.ancestors() {
                *counts.entry(parent).or_insert(0usize) += 1;
            }
        }
        let best = counts
            .into_iter()
            .filter(|(_, hits)| hits * 4 >= self.recent.len() * 3)
            .map(|(dir, _)| dir)
            .max_by_key(|dir| dir.components().count())?;
        best.file_name()?;
        if Some(best) == self.home.as_deref() {
            return Some(project_path(&self.cwd));
        }
        let mut area = best
            .ancestors()
            .take_while(|p| p.parent().is_some() && Some(*p) != self.home.as_deref() && !p.ends_with(".horon/scratch"))
            .find(|p| MARKERS.iter().any(|marker| p.join(marker).exists()))
            .unwrap_or(best);
        while area
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| GENERIC.contains(&s))
        {
            area = area.parent()?;
        }
        area.file_name().map(|_| area.to_owned())
    }
}

fn project_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    let mut parts = path.iter().peekable();
    while let Some(part) = parts.next() {
        let name = part.to_str().unwrap_or("");
        if matches!(name, "node_modules" | ".git" | "target" | ".venv") {
            break;
        }
        if name == ".hyper" && parts.peek().is_some_and(|p| *p == "worktree") && parts.clone().nth(1).is_some() {
            parts.nth(1);
        } else if let Some(repo) = name.strip_suffix("-wt").or_else(|| name.strip_suffix("-worktrees"))
            && !repo.is_empty()
            && parts.next().is_some()
        {
            out.push(repo);
        } else {
            out.push(part);
        }
    }
    out
}

fn patch_target(line: &str) -> Option<&str> {
    if let Some(header) = line.strip_prefix('[') {
        let (path, hash) = header.split_once(']')?.0.rsplit_once('#')?;
        return (hash.len() == 4 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then_some(path);
    }
    let (kind, path) = line.strip_prefix("*** ")?.split_once(": ")?;
    match kind {
        "Add File" | "Update File" | "Delete File" | "Edit File" => Some(path.strip_suffix(" all").unwrap_or(path)),
        "Move to" => Some(path),
        _ => None,
    }
}

// Read only heredoc destinations and apply_patch headers. Body text is data.
fn shell_targets(command: &str) -> Vec<String> {
    let mut targets = Vec::new();
    let mut lines = command.lines();
    while let Some(line) = lines.next() {
        let Some((before, after)) = line.split_once("<<") else {
            continue;
        };
        if after.starts_with('<') {
            continue;
        }
        let Some(words) = shlex::split(after.trim_start_matches('-')) else {
            continue;
        };
        let Some(delimiter) = words.first() else { continue };
        let body = lines.by_ref().take_while(|s| s.trim() != delimiter);
        if before.split_whitespace().any(|s| s == "apply_patch") {
            targets.extend(body.filter_map(|s| patch_target(s.trim_start())).map(str::to_owned));
        } else {
            body.for_each(drop);
            let Some(mut args) = shlex::split(before) else { continue };
            args.extend_from_slice(&words[1..]);
            for (i, arg) in args.iter().enumerate() {
                let target = if arg == "tee" {
                    args[i + 1..].iter().find(|s| !s.starts_with('-'))
                } else if matches!(arg.as_str(), ">" | ">>") {
                    args.get(i + 1)
                } else if arg.starts_with('>') {
                    targets.push(arg.trim_start_matches('>').to_owned());
                    continue;
                } else {
                    None
                };
                targets.extend(target.cloned());
            }
        }
    }
    targets
}

// Skip injected context and tag attributes. Keep the text of request wrappers.
fn visible(mut text: &str) -> String {
    let mut out = String::new();
    while let Some((before, rest)) = text.split_once('<') {
        out.push_str(before);
        out.push(' ');
        let Some((tag, tail)) = rest.split_once('>') else {
            return out;
        };
        let name = tag.split_whitespace().next().unwrap_or("");
        text = match name {
            "system-reminder"
            | "system_reminder"
            | "system"
            | "session_context"
            | "environment"
            | "environment_context"
            | "instructions"
            | "skill"
            | "secret"
            | "token"
            | "password" => {
                let Some((_, after)) = tail.split_once(&format!("</{name}>")) else {
                    return out;
                };
                after
            }
            _ => tail,
        };
    }
    out.push_str(text);
    out
}

fn korean(c: char) -> bool {
    ('ㄱ'..='힣').contains(&c)
}

// Match stems so particles and conjugations don't become separate title words.
const TERMS: &[(&str, &str)] = &[
    ("로그인", "login"),
    ("로그아웃", "logout"),
    ("로그", "logs"),
    ("인증", "auth"),
    ("권한", "permissions"),
    ("회원가입", "signup"),
    ("결제", "payment"),
    ("검색", "search"),
    ("필터", "filter"),
    ("화면", "screen"),
    ("설정", "settings"),
    ("설치", "setup"),
    ("초기화", "reset"),
    ("디자인", "design"),
    ("레이아웃", "layout"),
    ("다크", "dark"),
    ("모드", "mode"),
    ("테마", "theme"),
    ("색상", "color"),
    ("버튼", "button"),
    ("알림", "notifications"),
    ("탭", "tab"),
    ("이름", "name"),
    ("제목", "title"),
    ("자동", "auto"),
    ("세션", "session"),
    ("터미널", "terminal"),
    ("플러그인", "plugin"),
    ("연동", "integration"),
    ("연결", "connection"),
    ("성능", "performance"),
    ("속도", "speed"),
    ("메모리", "memory"),
    ("누수", "leak"),
    ("캐시", "cache"),
    ("서버", "server"),
    ("모델", "model"),
    ("도구", "tool"),
    ("키보드", "keyboard"),
    ("단축키", "shortcuts"),
    ("빌드", "build"),
    ("배포", "deploy"),
    ("문서", "docs"),
    ("테스트", "tests"),
    ("이미지", "image"),
    ("업로드", "upload"),
    ("다운로드", "download"),
    ("한글", "korean"),
    ("한국어", "korean"),
    ("번역", "translation"),
    ("버그", "fix"),
    ("오류", "fix"),
    ("에러", "fix"),
    ("수정", "fix"),
    ("고쳐", "fix"),
    ("해결", "fix"),
    ("최적화", "tuning"),
    ("개선", "improve"),
    ("구현", "add"),
    ("만들", "add"),
    ("추가", "add"),
    ("삭제", "remove"),
    ("리팩토링", "refactor"),
    ("분석", "analysis"),
    ("검토", "review"),
    ("리뷰", "review"),
    ("점검", "check"),
];

fn words(token: &str) -> Vec<&str> {
    let mut result = Vec::new();
    let mut rest = token;
    while !rest.is_empty() {
        if let Some(&(stem, word)) = TERMS.iter().find(|(s, _)| rest.starts_with(s)) {
            result.push(word);
            rest = &rest[stem.len()..];
        } else if rest.starts_with(korean) {
            rest = rest.trim_start_matches(korean);
        } else {
            let end = rest.find(korean).unwrap_or(rest.len());
            let (english, tail) = rest.split_at(end);
            if (2..=16).contains(&english.len()) && english.bytes().all(|b| b.is_ascii_lowercase()) {
                result.push(english);
            }
            rest = tail;
        }
    }
    result
}

pub(super) fn title(folder: &Path, prompt: &str) -> Option<String> {
    let folder = project_path(folder);
    let folder = folder
        .file_name()?
        .to_str()?
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-");
    if folder.is_empty()
        || matches!(folder.as_str(), "worktree" | ".hyper" | ".cache")
        || folder.chars().any(|c| !c.is_alphanumeric() && !"._-".contains(c))
    {
        return None;
    }
    let prompt = visible(prompt);
    if prompt.trim_start().starts_with('!') {
        return None;
    }
    let mut topic = Vec::new();
    let mut action = None;
    'lines: for line in prompt.lines() {
        if line.trim_start().starts_with("```") || line.contains("-----BEGIN") {
            break;
        }
        for raw in line.split_whitespace() {
            let token = raw
                .trim_matches(['`', '\'', '"', '(', ')', '[', ']', ',', '.', '!', '?', ':'])
                .to_lowercase();
            // Never split a path, credential or identifier into seemingly ordinary words.
            if matches!(token.as_str(), "key" | "--key" | "pwd" | "credentials")
                || [
                    "password",
                    "passwd",
                    "secret",
                    "bearer",
                    "authorization",
                    "api_key",
                    "api-key",
                    "apikey",
                    "token",
                    "비밀번호",
                    "비밀키",
                    "토큰",
                    "sk-",
                    "ghp_",
                    "github_pat_",
                    "xoxb-",
                    "xoxp-",
                    "private_key",
                    "access_key",
                ]
                .iter()
                .any(|key| token.contains(key))
            {
                continue 'lines;
            }
            if token.contains(['/', '\\', '.', '@', '=', ':', '#', '_', '$'])
                || token.chars().any(|c| c.is_ascii_digit())
            {
                continue;
            }
            for word in token.split('-').flat_map(words) {
                match word {
                    "the" | "an" | "and" | "or" | "of" | "for" | "in" | "on" | "to" | "at" | "is" | "it" | "with"
                    | "from" | "by" | "as" | "this" | "that" | "these" | "my" | "our" | "your" | "you" | "can"
                    | "could" | "would" | "please" | "help" | "me" | "need" | "want" | "just" | "do" | "new"
                    | "existing" | "ok" | "yes" | "continue" | "go" | "ahead" | "work" | "task" | "misc" | "brief"
                    | "file" | "read" | "issue" | "problem" | "worktree" | "branch" | "run" | "now" | "change"
                    | "again" | "using" | "use" => continue,
                    "fix" | "bug" | "error" | "repair" => action = Some("fix".to_owned()),
                    "add" | "implement" | "create" | "make" => action = Some("setup".to_owned()),
                    "optimize" | "tuning" => action = Some("tuning".to_owned()),
                    "update" | "improve" | "refactor" | "review" | "analysis" | "check" | "remove" => {
                        action = Some(word.to_owned())
                    }
                    _ if word != folder && !topic.iter().any(|s| s == word) => topic.push(word.to_owned()),
                    _ => (),
                }
                if topic.len() == 3 {
                    break 'lines;
                }
            }
        }
    }
    if topic.len() == 1 {
        topic.push(action?);
    }
    if topic.len() < 2 {
        return None;
    }
    while topic.len() >= 2 {
        let name = format!("{folder}/{}", topic.join("-"));
        if name.chars().count() <= 32 {
            return Some(name);
        }
        topic.pop();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prompt_requires_existing_paths_and_skips_injected_context() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        std::fs::create_dir_all(root.join("desktop/src/views"))?;
        std::fs::write(root.join("desktop/package.json"), "{}")?;
        std::fs::create_dir(root.join("mobile"))?;
        let mut area = Area::new(root);
        area.prompt("<system-reminder>mobile</system-reminder> [2026-12-15] missing/client https://example.org");
        area.tool("bash", &json!({"command":"echo desktop/src"}));
        assert_eq!(area.pick(), None);
        area.prompt("desktop에서 desktop/src/views 확인");
        assert_eq!(area.pick(), Some(root.join("desktop")));
        Ok(())
    }

    #[test]
    fn worktree_only_project_keeps_its_directory() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let cwd = tmp.path().join(".hyper/worktree/topic");
        let web = cwd.join("web");
        std::fs::create_dir_all(&web)?;
        std::fs::write(web.join("package.json"), "{}")?;
        let mut area = Area::new(&cwd);
        area.prompt("fix web payment flow");
        assert_eq!(area.pick(), Some(web));
        Ok(())
    }

    #[test]
    fn mixed_projects_follow_recent_three_quarters() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let mut area = Area::new(root);
        area.tool("read", &json!({"paths":["web/src/a.ts:4-8", "mobile/src/a.ts"]}));
        assert_eq!(area.pick(), Some(root.to_owned()));
        area.tool("edit", &json!({"file_path":"web/src/b.ts"}));
        area.tool("agentgrep", &json!({"path":"web/src/**/*.ts"}));
        assert_eq!(area.pick(), Some(root.join("web")));
        for _ in 0..30 {
            area.tool("bash", &json!({"cwd":"mobile"}));
        }
        assert_eq!(area.pick(), Some(root.join("mobile")));
        Ok(())
    }

    #[test]
    fn patch_and_heredoc_targets_normalize_to_the_original_project() -> std::io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        for (tool, input) in [
            (
                "apply_patch",
                json!({"patch_text":"*** Begin Patch\n*** Add File: .hyper/worktree/topic/web/src/new.rs\n*** End Patch"}),
            ),
            ("edit", json!({"input":"[web-wt/topic/src/view.rs#1Fe3]"})),
            ("read", json!({"file":"web-worktrees/topic/node_modules/pkg/index.js"})),
            (
                "bash",
                json!({"command":"cat <<'EOF' > 'web/src/a file.rs'\n*** Add File: unrelated/a.ts\nEOF"}),
            ),
            (
                "bash",
                json!({"cwd":"web", "command":"apply_patch <<'PATCH'\n*** Update File: src/a.rs\n*** Move to: src/b.rs\nPATCH"}),
            ),
        ] {
            let mut area = Area::new(root);
            area.tool(tool, &input);
            assert_eq!(area.pick(), Some(root.join("web")), "{input}");
        }
        Ok(())
    }

    #[test]
    fn titles_use_request_words_only() {
        let folder = Path::new("My App");
        for (prompt, expected) in [
            ("Please fix the device login", Some("my-app/device-login")),
            ("로그인 오류 고쳐줘", Some("my-app/login-fix")),
            (
                "/hyper TUI에서 설정 화면을 개선해줘",
                Some("my-app/tui-settings-screen"),
            ),
            (
                "<system-reminder>private account details</system-reminder>\nAPI_KEY=example\nFix src/hidden.rs payment flow",
                Some("my-app/payment-flow"),
            ),
            (
                "<user_request>Improve cache performance</user_request> Bearer private-data",
                Some("my-app/cache-performance"),
            ),
            ("performance regression testing", Some("my-app/performance-regression")),
            ("@private.md 읽고 진행해", None),
            ("password: hunter-secret", None),
            ("API key: pink-elephant", None),
            ("계속 진행해", None),
            ("ok", None),
        ] {
            assert_eq!(title(folder, prompt).as_deref(), expected, "{prompt}");
        }
    }
}
