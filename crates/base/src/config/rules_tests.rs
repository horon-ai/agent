//! `[rules]`: the switch for the rule collection horon-agent does not own.

use super::super::Config;

#[test]
fn omp_user_rules_default_off_and_parse_opt_in() {
    assert!(
        !Config::default().rules.omp_user,
        "reading ~/.omp/agent/rules must stay a decision the operator makes"
    );

    let cfg: Config = toml::from_str("[rules]\nomp_user = true\n").expect("the rules section parses");
    assert!(cfg.rules.omp_user);

    // The shipped template documents the switch without enabling it.
    let template = Config::default_config_file_contents();
    assert!(template.contains("[rules]"));
    assert!(template.contains("omp_user = false"));
}
