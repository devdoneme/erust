use larust_support::orm::sqlx;
use larust_support::serde_json::{json, Value};

#[derive(sqlx::FromRow)]
pub struct Category {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    pub is_active: i64,
    pub position: i64,
}

impl Category {
    /// Magento's nested `children_data` tree, built from the flat rows.
    pub fn tree(&self, all: &[Category], level: u32) -> Value {
        let children: Vec<Value> = all
            .iter()
            .filter(|c| c.parent_id == Some(self.id))
            .map(|c| c.tree(all, level + 1))
            .collect();
        json!({
            "id": self.id,
            "parent_id": self.parent_id.unwrap_or(0),
            "name": self.name,
            "is_active": self.is_active == 1,
            "position": self.position,
            "level": level,
            "children_data": children,
        })
    }
}
