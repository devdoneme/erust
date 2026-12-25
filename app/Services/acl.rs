//! The ACL resources there are (Magento's etc/acl.xml), for people to choose from.
use std::sync::OnceLock;

use larust_support::serde_json::{self, Value};

use super::{admin::ALL, ApiError, ApiResult};

pub fn tree() -> &'static Value {
    static TREE: OnceLock<Value> = OnceLock::new();
    TREE.get_or_init(|| serde_json::from_str(include_str!("../../config/acl.json")).expect("config/acl.json is part of the build"))
}

fn is_known(id: &str) -> bool {
    let groups = tree().as_array().into_iter().flatten();
    groups.flat_map(|g| g["children"].as_array().into_iter().flatten()).any(|r| r["id"] == id)
}

/// How people call it; nothing for what is not in the tree.
pub fn title(id: &str) -> Option<&'static str> {
    let groups = tree().as_array().into_iter().flatten();
    groups.flat_map(|g| g["children"].as_array().into_iter().flatten()).find(|r| r["id"] == id)?["title"].as_str()
}

pub fn list(resources: &str) -> Vec<&str> {
    resources.split(',').map(str::trim).filter(|r| !r.is_empty()).collect()
}

/// In one order and without doubles, so equal sets are equal texts.
pub fn normal<'a>(resources: impl IntoIterator<Item = &'a str>) -> String {
    let mut all: Vec<&str> = resources.into_iter().map(str::trim).filter(|r| !r.is_empty()).collect();
    if all.contains(&ALL) {
        return ALL.into();
    }
    all.sort_unstable();
    all.dedup();
    all.join(",")
}

/// What was chosen, if all of it exists.
pub fn checked(chosen: &[String]) -> ApiResult<String> {
    if let Some(unknown) = chosen.iter().find(|r| *r != ALL && !is_known(r)) {
        return Err(ApiError::bad_request(format!("There is no resource {unknown:?}.")));
    }
    Ok(normal(chosen.iter().map(String::as_str)))
}

/// Whether someone with `mine` may already do all of `theirs`.
pub fn covers(mine: &str, theirs: &str) -> bool {
    let mine = list(mine);
    mine.contains(&ALL) || list(theirs).iter().all(|r| mine.contains(r))
}
