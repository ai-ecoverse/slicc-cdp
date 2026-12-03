use std::path::{Path, PathBuf};
use std::sync::RwLock;

static PARAMS: RwLock<Vec<String>> = RwLock::new(Vec::new());

pub const ENV_PARAMS: &str = "PLAYWRIGHT_MCP_REDACT_URL_PARAMS";
pub const ENV_CONFIG: &str = "PLAYWRIGHT_MCP_CONFIG";
const DEFAULT_CONFIG: &str = ".playwright/cli.config.json";
const REDACTED: &str = "<redacted>";

pub fn install(names: Vec<String>) {
    if let Ok(mut params) = PARAMS.write() {
        *params = names;
    }
}

pub fn apply(text: &str) -> String {
    match PARAMS.read() {
        Ok(params) => redact(text, &params),
        Err(_) => text.to_string(),
    }
}

pub fn redact(text: &str, names: &[String]) -> String {
    let names: Vec<&str> = names.iter().map(String::as_str).filter(|name| !name.is_empty()).collect();
    if names.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at < text.len() {
        let ch = text[at..].chars().next().unwrap();
        if matches!(ch, '?' | '&' | '#') {
            let after = at + 1;
            if let Some(start) = names.iter().find_map(|name| value_start(text, after, name)) {
                let end = value_end(text, start);
                if end > start {
                    out.push_str(&text[copied..start]);
                    out.push_str(REDACTED);
                    copied = end;
                    at = end;
                    continue;
                }
            }
        }
        at += ch.len_utf8();
    }
    out.push_str(&text[copied..]);
    out
}

fn value_start(text: &str, from: usize, name: &str) -> Option<usize> {
    let mut rest = text[from..].chars();
    let mut used = 0;
    for wanted in name.chars() {
        let got = rest.next()?;
        if !got.to_lowercase().eq(wanted.to_lowercase()) {
            return None;
        }
        used += got.len_utf8();
    }
    (rest.next() == Some('=')).then_some(from + used + 1)
}

fn value_end(text: &str, from: usize) -> usize {
    text[from..]
        .find(|c: char| c.is_whitespace() || matches!(c, '&' | '#' | '"' | '\'' | '<' | '>' | '(' | ')' | '[' | ']' | '`' | '\\'))
        .map_or(text.len(), |offset| from + offset)
}

pub struct Sources<'a> {
    pub flag: Option<&'a str>,
    pub cwd: &'a Path,
    pub env: &'a dyn Fn(&str) -> Option<String>,
}

pub fn configured(sources: &Sources) -> Result<Vec<String>, String> {
    let mut names: Option<Vec<String>> = None;
    if let Some(global) = global_config(sources.env) {
        if global.is_file() {
            names = read(&global)?.or(names);
        }
    }
    if let Some(file) = config_file(sources) {
        names = read(&file)?.or(names);
    }
    if let Some(list) = (sources.env)(ENV_PARAMS).filter(|value| !value.is_empty()) {
        names = Some(list.split(',').map(|name| name.trim().to_string()).collect());
    }
    Ok(names.unwrap_or_default().into_iter().filter(|name| !name.is_empty()).collect())
}

fn global_config(env: &dyn Fn(&str) -> Option<String>) -> Option<PathBuf> {
    let home = env("PWTEST_CLI_GLOBAL_CONFIG")
        .or_else(|| if cfg!(windows) { env("USERPROFILE").or_else(|| env("HOME")) } else { env("HOME").or_else(|| env("USERPROFILE")) })
        .filter(|home| !home.is_empty())?;
    Some(Path::new(&home).join(".playwright").join("cli.config.json"))
}

fn config_file(sources: &Sources) -> Option<PathBuf> {
    if let Some(flag) = sources.flag.filter(|flag| !flag.is_empty()) {
        return Some(sources.cwd.join(flag));
    }
    let default = sources.cwd.join(DEFAULT_CONFIG);
    if default.is_file() {
        return Some(default);
    }
    (sources.env)(ENV_CONFIG).filter(|value| !value.is_empty()).map(|value| sources.cwd.join(value))
}

fn read(path: &Path) -> Result<Option<Vec<String>>, String> {
    let shown = path.display();
    let raw = std::fs::read_to_string(path).map_err(|err| format!("config file {shown}: {err}"))?;
    let raw = raw.strip_prefix('\u{feff}').unwrap_or(&raw);
    if path.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("ini")) {
        return Ok(from_ini(raw));
    }
    let value: serde_json::Value = serde_json::from_str(raw).map_err(|err| format!("config file {shown}: {err}"))?;
    match value.get("redactUrlParams") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .map(|item| item.as_str().map(str::to_string))
            .collect::<Option<Vec<_>>>()
            .map(Some)
            .ok_or_else(|| format!("config file {shown}: redactUrlParams must be an array of strings")),
        Some(_) => Err(format!("config file {shown}: redactUrlParams must be an array of strings")),
    }
}

fn from_ini(raw: &str) -> Option<Vec<String>> {
    let mut names: Option<Vec<String>> = None;
    for line in raw.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            break;
        }
        if line.is_empty() || line.starts_with(';') || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = unquote(value.trim());
        match key.trim() {
            "redactUrlParams" => names = Some(vec![value]),
            "redactUrlParams[]" => names.get_or_insert_with(Vec::new).push(value),
            _ => {}
        }
    }
    names
}

fn unquote(value: &str) -> String {
    for quote in ['"', '\''] {
        if value.len() >= 2 && value.starts_with(quote) && value.ends_with(quote) {
            return value[1..value.len() - 1].to_string();
        }
    }
    value.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|name| name.to_string()).collect()
    }

    #[test]
    fn listed_values_are_replaced_in_query_and_fragment() {
        let text = "Page URL: http://localhost:8080/callback?code=abc123&session_state=s1#access_token=T9&x=1";
        assert_eq!(
            redact(text, &names(&["code", "access_token"])),
            "Page URL: http://localhost:8080/callback?code=<redacted>&session_state=s1#access_token=<redacted>&x=1"
        );
    }

    #[test]
    fn names_match_case_insensitively_and_exactly() {
        let text = "https://h/p?CODE=a&code_challenge=b&xcode=c&code=";
        assert_eq!(redact(text, &names(&["code"])), "https://h/p?CODE=<redacted>&code_challenge=b&xcode=c&code=");
    }

    #[test]
    fn values_stop_at_quotes_brackets_and_whitespace() {
        let text = "{\"url\":\"https://h/?token=abc\"} (https://h/?token=def) [https://h/?token=ghi] https://h/?token=jkl\tend";
        assert_eq!(
            redact(text, &names(&["token"])),
            "{\"url\":\"https://h/?token=<redacted>\"} (https://h/?token=<redacted>) [https://h/?token=<redacted>] https://h/?token=<redacted>\tend"
        );
    }

    #[test]
    fn nothing_listed_changes_nothing() {
        let text = "https://h/?code=abc";
        assert_eq!(redact(text, &[]), text);
        assert_eq!(redact(text, &names(&["", "state"])), text);
        assert_eq!(redact("日本語?code=é1 end", &names(&["code"])), "日本語?code=<redacted> end");
    }

    fn scratch(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("slicc-url-params-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join(".playwright")).unwrap();
        dir
    }

    fn load(cwd: &Path, flag: Option<&str>, vars: &[(&str, &str)]) -> Result<Vec<String>, String> {
        let vars: Vec<(String, String)> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        let env = move |name: &str| vars.iter().find(|(k, _)| k == name).map(|(_, v)| v.clone());
        configured(&Sources { flag, cwd, env: &env })
    }

    #[test]
    fn env_beats_config_files_and_the_local_file_beats_the_global_one() {
        let home = scratch("home");
        let cwd = scratch("cwd");
        std::fs::write(home.join(".playwright/cli.config.json"), r#"{"redactUrlParams":["global"]}"#).unwrap();
        let home_s = home.to_str().unwrap();
        assert_eq!(load(&cwd, None, &[("HOME", home_s), ("USERPROFILE", home_s)]).unwrap(), names(&["global"]));
        std::fs::write(cwd.join(".playwright/cli.config.json"), r#"{"redactUrlParams":["local"]}"#).unwrap();
        assert_eq!(load(&cwd, None, &[("HOME", home_s), ("USERPROFILE", home_s)]).unwrap(), names(&["local"]));
        std::fs::write(cwd.join(".playwright/cli.config.json"), r#"{"outputDir":"x"}"#).unwrap();
        assert_eq!(load(&cwd, None, &[("HOME", home_s), ("USERPROFILE", home_s)]).unwrap(), names(&["global"]));
        assert_eq!(
            load(&cwd, None, &[("HOME", home_s), ("USERPROFILE", home_s), (ENV_PARAMS, " code , ,state ")]).unwrap(),
            names(&["code", "state"])
        );
        assert_eq!(load(&cwd, None, &[("HOME", home_s), ("USERPROFILE", home_s), (ENV_PARAMS, "")]).unwrap(), names(&["global"]));
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn the_flag_then_the_default_file_then_the_env_file_is_read() {
        let cwd = scratch("pick");
        std::fs::write(cwd.join("flag.json"), r#"{"redactUrlParams":["flag"]}"#).unwrap();
        std::fs::write(cwd.join("env.json"), r#"{"redactUrlParams":["env"]}"#).unwrap();
        assert_eq!(load(&cwd, None, &[(ENV_CONFIG, "env.json")]).unwrap(), names(&["env"]));
        std::fs::write(cwd.join(".playwright/cli.config.json"), r#"{"redactUrlParams":["default"]}"#).unwrap();
        assert_eq!(load(&cwd, None, &[(ENV_CONFIG, "env.json")]).unwrap(), names(&["default"]));
        assert_eq!(load(&cwd, Some("flag.json"), &[(ENV_CONFIG, "env.json")]).unwrap(), names(&["flag"]));
        let _ = std::fs::remove_dir_all(&cwd);
    }

    #[test]
    fn ini_files_and_bad_files() {
        let cwd = scratch("ini");
        std::fs::write(cwd.join("a.ini"), "; c\nbrowser.browserName=chromium\nredactUrlParams[]=code\nredactUrlParams[] = \"state\"\n[other]\nredactUrlParams[]=no\n").unwrap();
        assert_eq!(load(&cwd, Some("a.ini"), &[]).unwrap(), names(&["code", "state"]));
        std::fs::write(cwd.join("b.ini"), "redactUrlParams=code\n").unwrap();
        assert_eq!(load(&cwd, Some("b.ini"), &[]).unwrap(), names(&["code"]));
        std::fs::write(cwd.join("bad.json"), "{").unwrap();
        assert!(load(&cwd, Some("bad.json"), &[]).unwrap_err().contains("bad.json"));
        std::fs::write(cwd.join("type.json"), r#"{"redactUrlParams":"code"}"#).unwrap();
        assert!(load(&cwd, Some("type.json"), &[]).unwrap_err().contains("array of strings"));
        assert!(load(&cwd, Some("missing.json"), &[]).unwrap_err().contains("missing.json"));
        assert_eq!(load(&cwd, None, &[]).unwrap(), Vec::<String>::new());
        let _ = std::fs::remove_dir_all(&cwd);
    }
}
