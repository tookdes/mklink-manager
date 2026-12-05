use std::path::Path;

#[derive(Clone)]
pub struct RuleEntry {
    pub name: String,
    pub path: String,
    pub entry_type: String,
    pub description: String,
    pub category: String,
}

impl RuleEntry {
    pub fn expanded_path(&self) -> String {
        expand_env_vars(&self.path)
    }

    pub fn path_exists(&self) -> bool {
        Path::new(&self.expanded_path()).exists()
    }
}

pub fn expand_env_vars(path: &str) -> String {
    let mut result = String::with_capacity(path.len());
    let mut rest = path;

    while let Some(start) = rest.find('%') {
        result.push_str(&rest[..start]);
        let after_start = &rest[start + 1..];
        let Some(end) = after_start.find('%') else {
            result.push_str(&rest[start..]);
            return result;
        };

        let name = &after_start[..end];
        if name.is_empty() {
            result.push_str("%%");
        } else if let Ok(value) = std::env::var(name) {
            result.push_str(&value);
        } else {
            result.push('%');
            result.push_str(name);
            result.push('%');
        }
        rest = &after_start[end + 1..];
    }

    result.push_str(rest);
    result
}

fn category_from_filename(filename: &str) -> &str {
    if filename.contains("dev_tools") && !filename.contains("mobile") {
        "开发工具"
    } else if filename.contains("ai_tools") {
        "AI 工具"
    } else if filename.contains("game_platforms") {
        "游戏平台"
    } else if filename.contains("cn_apps") {
        "国产软件"
    } else if filename.contains("mobile_dev") {
        "移动开发"
    } else {
        "通用"
    }
}

pub fn load_rules_from_dir(dir: &str) -> Result<Vec<RuleEntry>, String> {
    let dir_path = Path::new(dir);
    if !dir_path.is_dir() {
        return Err("所选路径不是文件夹".to_string());
    }

    let mut rules = Vec::new();

    let entries =
        std::fs::read_dir(dir_path).map_err(|e| format!("读取文件夹失败: {}", e))?;

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }

        let filename = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("");

        // Skip non-rule config files (e.g. cdisk_cleaner_config.json which has {order, states})
        if filename == "cdisk_cleaner_config.json" {
            continue;
        }

        let category = category_from_filename(filename);

        let content = match std::fs::read_to_string(&path) {
            Ok(c) => c,
            Err(_) => continue,
        };

        let parsed: Vec<Vec<serde_json::Value>> = match serde_json::from_str(&content) {
            Ok(v) => v,
            Err(_) => continue,
        };

        for arr in parsed {
            if arr.len() >= 5 {
                let name = arr[0].as_str().unwrap_or("").to_string();
                let rule_path = arr[1].as_str().unwrap_or("").to_string();
                let entry_type = arr[2].as_str().unwrap_or("dir").to_string();
                let description = arr[4].as_str().unwrap_or("").to_string();

                if !name.is_empty() && !rule_path.is_empty() {
                    rules.push(RuleEntry {
                        name,
                        path: rule_path,
                        entry_type,
                        description,
                        category: category.to_string(),
                    });
                }
            }
        }
    }

    // Sort so specific categories come before "通用", then dedup keeps the categorized entry
    rules.sort_by(|a, b| {
        let a_generic = a.category == "通用";
        let b_generic = b.category == "通用";
        a_generic
            .cmp(&b_generic)
            .then(a.path.cmp(&b.path))
    });

    let mut seen = std::collections::HashSet::new();
    rules.retain(|r| seen.insert(r.path.clone()));

    // Only keep rules whose expanded path actually exists on this machine
    rules.retain(|r| r.path_exists());

    // Final sort: category then name
    rules.sort_by(|a, b| a.category.cmp(&b.category).then(a.name.cmp(&b.name)));

    Ok(rules)
}

pub fn categories(rules: &[RuleEntry]) -> Vec<String> {
    let mut cats: Vec<String> = rules.iter().map(|r| r.category.clone()).collect();
    cats.sort();
    cats.dedup();
    cats.insert(0, "全部".to_string());
    cats
}

pub fn filter_by_category<'a>(rules: &'a [RuleEntry], cat: &str) -> Vec<&'a RuleEntry> {
    if cat == "全部" {
        rules.iter().collect()
    } else {
        rules.iter().filter(|r| r.category == cat).collect()
    }
}
