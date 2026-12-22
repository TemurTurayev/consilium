//! An append-only decision ledger. Head changes and audit records commit together.
use super::{Method, Proposal};
use anyhow::{ensure, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Head {
    pub id: i64,
    pub generation: i64,
    pub method: Method,
}
impl Default for Head {
    fn default() -> Self {
        Self {
            id: 0,
            generation: 0,
            method: Method::default(),
        }
    }
}

pub(super) fn open(base: &Path) -> Result<Connection> {
    let dir = base.join("team-skills");
    crate::safety::ensure_owner_only_dir(&dir)?;
    let path = dir.join("library.sqlite");
    ensure!(!path.is_symlink(), "refusing a linked library");
    let db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(2))?;
    db.execute_batch("CREATE TABLE IF NOT EXISTS decisions(
 id INTEGER PRIMARY KEY AUTOINCREMENT, created INTEGER NOT NULL, scope TEXT NOT NULL,
 parent INTEGER NOT NULL, method TEXT NOT NULL, outcome TEXT NOT NULL, detail TEXT NOT NULL);
 CREATE TABLE IF NOT EXISTS heads(scope TEXT PRIMARY KEY, version INTEGER NOT NULL, generation INTEGER NOT NULL);")?;
    Ok(db)
}

pub(super) fn head(db: &Connection, scope: &str) -> Result<Head> {
    let row = db
        .query_row(
            "SELECT version,generation FROM heads WHERE scope=?1",
            [scope],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
        )
        .optional()?;
    let (id, generation) = row.unwrap_or_default();
    let method = if id == 0 {
        Method::default()
    } else {
        let code: String = db.query_row(
            "SELECT method FROM decisions WHERE id=?1 AND scope=?2 AND outcome='accepted'",
            params![id, scope],
            |r| r.get(0),
        )?;
        Method::parse(&code)?
    };
    Ok(Head {
        id,
        generation,
        method,
    })
}

pub(super) fn record(
    base: &Path,
    p: &Proposal,
    mut accept: bool,
    mut detail: Value,
) -> Result<Value> {
    let mut db = open(base)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let now = head(&tx, &p.scope)?;
    if now != p.base {
        accept = false;
        detail["reason"] = json!("stale base: active version changed");
    }
    let outcome = if accept { "accepted" } else { "retained" };
    detail["suggestion"] = json!(p.reason);
    detail["suite"] = json!(super::suite_id());
    tx.execute("INSERT INTO decisions(created,scope,parent,method,outcome,detail) VALUES (unixepoch(),?1,?2,?3,?4,?5)",
 params![p.scope,p.base.id,p.next.code(),outcome,detail.to_string()])?;
    let id = tx.last_insert_rowid();
    if accept {
        tx.execute("INSERT INTO heads(scope,version,generation) VALUES (?1,?2,1) ON CONFLICT(scope) DO UPDATE SET version=excluded.version,generation=generation+1",params![p.scope,id])?;
    }
    tx.commit()?;
    detail["active"] = json!(if accept { id } else { now.id });
    detail["outcome"] = json!(outcome);
    detail["scope"] = json!(p.scope);
    detail["method"] = json!(p.next.code());
    detail["decision"] = json!(id);
    Ok(detail)
}

pub fn rollback(base: &Path, version: i64) -> Result<()> {
    ensure!(version > 0, "expected an active version id");
    let mut db = open(base)?;
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let (scope, parent): (String, i64) = tx.query_row(
        "SELECT scope,parent FROM decisions WHERE id=?1 AND outcome='accepted'",
        [version],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    ensure!(
        head(&tx, &scope)?.id == version,
        "version is no longer active"
    );
    tx.execute(
        "UPDATE heads SET version=?1,generation=generation+1 WHERE scope=?2",
        params![parent, scope],
    )?;
    let restored = head(&tx, &scope)?;
    tx.execute("INSERT INTO decisions(created,scope,parent,method,outcome,detail) VALUES (unixepoch(),?1,?2,?3,'rollback',?4)",params![scope,version,restored.method.code(),json!({"restored":parent,"reason":"operator rollback"}).to_string()])?;
    tx.commit()?;
    Ok(())
}

pub fn history(base: &Path) -> Result<Value> {
    let db = open(base)?;
    let mut stmt=db.prepare("SELECT d.id,d.created,d.scope,d.parent,d.method,d.outcome,d.detail,coalesce(h.version,0) FROM decisions d LEFT JOIN heads h USING(scope) ORDER BY d.id DESC")?;
    let mut rows = stmt.query([])?;
    let mut entries = vec![];
    while let Some(row) = rows.next()? {
        entries.push(json!({"id":row.get::<_,i64>(0)?,"time":row.get::<_,i64>(1)?,"scope":row.get::<_,String>(2)?,"parent":row.get::<_,i64>(3)?,"method":row.get::<_,String>(4)?,"outcome":row.get::<_,String>(5)?,"evidence":serde_json::from_str::<Value>(&row.get::<_,String>(6)?)?,"active":row.get::<_,i64>(7)?}));
    }
    Ok(json!({"default":Method::default().code(),"suite":super::suite_id(),"decisions":entries}))
}
