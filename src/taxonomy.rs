use eyre::{Result, ensure};
use regex::Regex;
use rusqlite::{Connection, params};
use serde::Deserialize;
use std::{collections::BTreeSet, str::FromStr};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize)]
#[serde(try_from = "String")]
pub struct Category(String);

impl TryFrom<String> for Category {
    type Error = eyre::Report;
    fn try_from(path: String) -> Result<Self> {
        ensure!(
            !path.contains(char::is_control)
                && path.split('/').all(|s| !s.is_empty() && s.trim() == s),
            "invalid category path: {path:?}"
        );
        Ok(Self(path))
    }
}
impl FromStr for Category {
    type Err = eyre::Report;
    fn from_str(path: &str) -> Result<Self> {
        Self::try_from(path.to_owned())
    }
}
impl Category {
    pub fn path(&self) -> &str {
        &self.0
    }
    fn under(&self, parent: &Self) -> bool {
        self == parent
            || self
                .0
                .strip_prefix(parent.path())
                .is_some_and(|s| s.starts_with('/'))
    }
}

pub type Tree = BTreeSet<Category>;

pub fn parse(input: &str) -> Result<Tree> {
    let mut tree = Tree::new();
    for line in input.lines().filter(|s| !s.is_empty()) {
        for (i, _) in line.match_indices('/') {
            tree.insert(line[..i].parse()?);
        }
        tree.insert(line.parse()?);
    }
    ensure!(!tree.is_empty(), "empty taxonomy");
    Ok(tree)
}

pub fn load(db: &Connection) -> Result<Tree> {
    let mut query = db.prepare("SELECT path FROM categories")?;
    query
        .query_map([], |row| row.get::<_, String>(0))?
        .map(|s| Category::try_from(s?))
        .collect()
}

pub fn insert(db: &Connection, tree: &Tree) -> Result<()> {
    let mut stmt = db.prepare("INSERT INTO categories(path) VALUES (?) ON CONFLICT DO NOTHING")?;
    for node in tree {
        stmt.execute([node.path()])?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    from: Option<Category>,
    title: Option<String>,
    to: Category,
    #[serde(default)]
    keep_children: bool,
}

pub fn reclassify(
    db: &mut Connection,
    rules: &str,
    replacement: Option<Tree>,
    apply: bool,
) -> Result<usize> {
    let tx = db.transaction()?;
    let old = load(&tx)?;
    let tree = replacement.as_ref().unwrap_or(&old);
    let mut compiled = Vec::new();
    for rule in serde_json::from_str::<Vec<Rule>>(rules)? {
        ensure!(
            tree.contains(&rule.to),
            "unknown destination: {}",
            rule.to.path()
        );
        if let Some(from) = &rule.from {
            ensure!(old.contains(from), "unknown source: {}", from.path());
        }
        ensure!(
            !rule.keep_children || rule.from.is_some(),
            "keep_children requires from"
        );
        let pattern = rule.title.as_deref().map(Regex::new).transpose()?;
        compiled.push((rule, pattern));
    }
    if replacement.is_some() {
        insert(&tx, tree)?;
    }
    let mut count = 0;
    {
        let mut items = tx.prepare("SELECT id,title,category FROM items ORDER BY id")?;
        let mut rows = items.query([])?;
        let mut update =
            tx.prepare("UPDATE items SET category=?, classified_by='rule' WHERE id=?")?;
        while let Some(row) = rows.next()? {
            let id = super::ItemId(row.get(0)?);
            let title: String = row.get(1)?;
            let category = row
                .get::<_, Option<String>>(2)?
                .map(Category::try_from)
                .transpose()?;
            let mut target = category.clone();
            for (rule, pattern) in &compiled {
                if pattern.as_ref().is_some_and(|p| !p.is_match(&title)) {
                    continue;
                }
                let suffix = if let Some(from) = &rule.from {
                    let Some(current) = category.as_ref().filter(|c| c.under(from)) else {
                        continue;
                    };
                    if rule.keep_children {
                        &current.path()[from.path().len()..]
                    } else {
                        ""
                    }
                } else {
                    ""
                };
                target = Some(format!("{}{suffix}", rule.to.path()).parse()?);
                break;
            }
            if let Some(dest) = &target {
                ensure!(
                    tree.contains(dest),
                    "item {} would lose category {}",
                    id.0,
                    dest.path()
                );
                if category != target {
                    println!(
                        "{}\t{} -> {}",
                        id.0,
                        category.as_ref().map_or("-", Category::path),
                        dest.path()
                    );
                    count += 1;
                    if apply {
                        update.execute(params![dest.path(), id.0])?;
                    }
                }
            }
        }
    }
    if apply {
        for node in old.difference(tree) {
            tx.execute("DELETE FROM categories WHERE path=?", [node.path()])?;
        }
        tx.commit()?;
    }
    Ok(count)
}
