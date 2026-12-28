//! `/model`: the list of models, and switching to one by name.

use super::{Incoming, runtime};
use horon_agent_sdk::{Error, HoronAgentClient};

/// The daemon's models together with those the endpoint reports now.
///
/// Opening the list is the request to see what the endpoint offers: a profile
/// that reads its live `/models` catalog only on an explicit refresh would
/// otherwise list just its configured models. A daemon that cannot refresh, or
/// an endpoint that did not answer, still lists the catalog it has.
pub(super) fn list(client: &HoronAgentClient, session_id: &str) -> Result<(Vec<String>, Option<String>), Error> {
    let refreshed: Vec<String> = match client.runtime_command(
        session_id,
        horon_agent_sdk::api::RuntimeCommand::RefreshModelList,
        Vec::new(),
    ) {
        Ok(output) => runtime::refreshed_models(&output.data),
        Err(_) => Vec::new(),
    };
    let (mut models, current) = client.list_models(session_id)?;
    for model in refreshed {
        if !models.contains(&model) {
            models.push(model);
        }
    }
    Ok((models, current))
}

/// Switch to `name`. An endpoint may take a name that it does not list, so such
/// a name is set as well, but the answer says so: it is a typo more often.
pub(super) fn set(client: &HoronAgentClient, session_id: &str, name: String) -> Result<Incoming, Error> {
    // The endpoint is asked only about a name the daemon does not know. Read
    // first: once set, the name is in the list as the current one.
    let mut unlisted = None;
    if let Ok((models, _)) = client.list_models(session_id)
        && !is_listed(&name, &models)
        && let Ok((models, _)) = list(client, session_id)
        && models.len() > 1
        && !is_listed(&name, &models)
    {
        unlisted = Some(closest(&name, &models));
    }
    client.set_model(session_id, &name)?;
    Ok(Incoming::ModelSet { name, unlisted })
}

/// Whether `models` has `name`, with or without its `provider:` in front.
fn is_listed(name: &str, models: &[String]) -> bool {
    let name = name.to_lowercase();
    models
        .iter()
        .map(|model| model.to_lowercase())
        .any(|model| model == name || name.ends_with(&format!(":{model}")) || model.ends_with(&format!(":{name}")))
}

/// The model whose name needs the fewest changes to become `name`, if that is
/// few enough for a typo.
fn closest(name: &str, models: &[String]) -> Option<String> {
    models
        .iter()
        .map(|model| (distance(&name.to_lowercase(), &model.to_lowercase()), model))
        .min_by_key(|(changes, _)| *changes)
        .filter(|(changes, model)| *changes <= model.chars().count() / 3)
        .map(|(_, model)| model.clone())
}

/// Levenshtein distance.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, left) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, right) in b.iter().enumerate() {
            let replaced = diagonal + usize::from(left != *right);
            diagonal = row[j + 1];
            row[j + 1] = replaced.min(diagonal + 1).min(row[j] + 1);
        }
    }
    row[b.len()]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mistyped_model_name_finds_the_one_that_was_meant() {
        let models = ["claude-opus-5-5", "gpt-6-codex", "local:qwen4"].map(String::from);
        assert_eq!(closest("claude-opus-5.5", &models).as_deref(), Some("claude-opus-5-5"));
        assert_eq!(closest("gtp-6-codex", &models).as_deref(), Some("gpt-6-codex"));
        assert_eq!(closest("something-else", &models), None);

        assert!(is_listed("Qwen4", &models) && is_listed("local:qwen4", &models));
        assert!(is_listed("openai:gpt-6-codex", &models));
        assert!(!is_listed("gpt-6", &models));
    }
}
