//! Aliases select an account for new work. Durable cloud bindings store its
//! credential generation, which is never reassigned to a different login.
use super::db_error;
use crate::{Engine, model::Fault, sites::session::SessionCookie};
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};

pub(crate) const LEGACY_ID: &str = "legacy-default";
#[derive(Clone, Default)]
pub(crate) enum Selector {
    #[default]
    Active,
    Name(String),
    Id(String),
}
pub(crate) struct Account {
    pub id: String,
    pub name: String,
    pub active: bool,
    pub member: Option<String>,
    pub cookies: Vec<SessionCookie>,
}
fn missing() -> Fault {
    Fault::new(
        "ACCOUNT_UNAVAILABLE",
        "account",
        "The selected Quark account no longer exists; choose an account and start a new task",
    )
}
fn invalid() -> Fault {
    Fault::new(
        "INVALID_ARGUMENT",
        "account",
        "Use a Quark account alias of 1..64 bytes containing letters, digits, hyphens or underscores",
    )
}
fn check_name(s: &str) -> Result<(), Fault> {
    if s.is_empty()
        || s.len() > 64
        || !s
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    {
        Err(invalid())
    } else {
        Ok(())
    }
}
fn criteria(s: &Selector) -> (&'static str, &str) {
    match s {
        Selector::Active => ("active", "1"),
        Selector::Name(v) => ("alias", v),
        Selector::Id(v) => ("id", v),
    }
}
fn slot(name: &str) -> String {
    if name == "default" {
        "site-session:quark".into()
    } else {
        format!("site-session:quark:{name}")
    }
}
pub(crate) fn init(conn: &mut rusqlite::Connection) -> Result<(), Fault> {
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    tx.execute_batch("CREATE TABLE IF NOT EXISTS quark_profiles(id TEXT PRIMARY KEY,alias TEXT NOT NULL UNIQUE,slot TEXT NOT NULL UNIQUE,active INTEGER NOT NULL CHECK(active IN (0,1)),member TEXT,subject TEXT);
    CREATE UNIQUE INDEX IF NOT EXISTS quark_active ON quark_profiles(active) WHERE active=1;").map_err(db_error)?;
    tx.execute("INSERT OR IGNORE INTO quark_profiles(id,alias,slot,active) SELECT ?1,'default',id,NOT EXISTS(SELECT 1 FROM quark_profiles WHERE active=1) FROM documents WHERE id='site-session:quark' AND json_array_length(body)>0",[LEGACY_ID]).map_err(db_error)?;
    tx.commit().map_err(db_error)
}
impl Engine {
    pub fn named_account(&self, site: &str, name: &str) -> Result<Self, Fault> {
        if site != "quark" {
            return Err(Fault::new(
                "INVALID_ARGUMENT",
                "account",
                "Named accounts are available for Quark",
            ));
        }
        check_name(name)?;
        Ok(Self {
            quark_selector: Selector::Name(name.into()),
            ..self.clone()
        })
    }
    pub(crate) fn pinned_quark(&self, id: &str) -> Self {
        Self {
            quark_selector: Selector::Id(id.into()),
            ..self.clone()
        }
    }
    pub(crate) fn selected_quark(&self) -> Result<Option<Account>, Fault> {
        let (col, value) = criteria(&self.quark_selector);
        let conn = self.store.conn.lock().map_err(db_error)?;
        let row=conn.query_row(&format!("SELECT p.id,p.alias,p.active,p.member,d.body FROM quark_profiles p JOIN documents d ON d.id=p.slot WHERE p.{col}=?1"),[value],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get::<_,String>(4)?))).optional().map_err(db_error)?;
        match row {
            Some((id, name, active, member, body)) => Ok(Some(Account {
                id,
                name,
                active,
                member,
                cookies: serde_json::from_str(&body).map_err(db_error)?,
            })),
            None if matches!(self.quark_selector, Selector::Id(_)) => Err(missing()),
            None => Ok(None),
        }
    }
    pub fn scoped_account(&self, site: &str, alias: Option<&str>) -> Result<Self, Fault> {
        match alias {
            Some(name) => self.named_account(site, name),
            None => Ok(self.clone()),
        }
    }
    pub fn quark_login_name(&self) -> Result<String, Fault> {
        if let Selector::Name(n) = &self.quark_selector {
            return Ok(n.clone());
        }
        Ok(self
            .selected_quark()?
            .map_or_else(|| "default".into(), |p| p.name))
    }
    pub fn quark_login_target(&self) -> Result<Self, Fault> {
        self.named_account("quark", &self.quark_login_name()?)
    }
    pub fn quark_accounts(&self) -> Result<Value, Fault> {
        let conn = self.store.conn.lock().map_err(db_error)?;
        let mut stmt=conn.prepare("SELECT p.alias,p.active,p.member,json_array_length(d.body) FROM quark_profiles p JOIN documents d ON d.id=p.slot ORDER BY p.alias").map_err(db_error)?;
        let entries=stmt.query_map([],|r| Ok(json!({"name":r.get::<_,String>(0)?,"active":r.get::<_,bool>(1)?,"member_type":r.get::<_,Option<String>>(2)?,"stored_cookies":r.get::<_,u64>(3)?}))).map_err(db_error)?.collect::<Result<Vec<_>,_>>().map_err(db_error)?;
        Ok(json!({"site":"quark","accounts":entries}))
    }
    pub fn use_quark_account(&self, name: &str) -> Result<Value, Fault> {
        check_name(name)?;
        let mut conn = self.store.conn.lock().map_err(db_error)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        tx.execute("UPDATE quark_profiles SET active=0 WHERE active=1", [])
            .map_err(db_error)?;
        if tx
            .execute("UPDATE quark_profiles SET active=1 WHERE alias=?1", [name])
            .map_err(db_error)?
            != 1
        {
            return Err(missing());
        }
        tx.commit().map_err(db_error)?;
        drop(conn);
        self.named_account("quark", name)?
            .site_session_status("quark")
    }
    pub(crate) fn save_quark_session(
        &self,
        cookies: &[SessionCookie],
        member: Option<&str>,
        subject: Option<&str>,
    ) -> Result<Value, Fault> {
        let (col, value) = criteria(&self.quark_selector);
        let mut conn = self.store.conn.lock().map_err(db_error)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        let old=tx.query_row(&format!("SELECT p.id,p.alias,p.member,p.subject,d.body FROM quark_profiles p JOIN documents d ON p.slot=d.id WHERE p.{col}=?1"),[value],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?,r.get::<_,Option<String>>(2)?,r.get::<_,Option<String>>(3)?,r.get::<_,String>(4)?))).optional().map_err(db_error)?;
        let mut id = uuid::Uuid::new_v4().to_string();
        let mut tier = member.map(str::to_owned);
        let mut verified_subject = subject.map(str::to_owned);
        let name = if let Some((old_id, name, old_member, old_subject, body)) = old {
            let previous: Vec<SessionCookie> = serde_json::from_str(&body).map_err(db_error)?;
            let same_cookie = previous.iter().any(|p| {
                p.name == "__pus"
                    && !p.value.is_empty()
                    && cookies
                        .iter()
                        .any(|c| c.name == "__pus" && c.value == p.value)
            });
            let identities = old_subject.as_deref().zip(subject);
            let same = crate::safety::quark_generation_reusable(
                identities.is_some(),
                identities.is_some_and(|(a, b)| a == b),
                same_cookie,
            );
            if same {
                id = old_id;
                tier = tier.or(old_member);
                verified_subject = verified_subject.or(old_subject);
            } else if matches!(self.quark_selector, Selector::Id(_)) {
                return Err(missing());
            }
            name
        } else {
            match &self.quark_selector {
                Selector::Name(n) => n.clone(),
                Selector::Active => "default".into(),
                Selector::Id(_) => return Err(missing()),
            }
        };
        let primary = cookies
            .iter()
            .find(|c| c.name == "__pus" && !c.value.is_empty())
            .map(|c| &c.value);
        let duplicate=tx.query_row(
            "SELECT p.alias FROM quark_profiles p JOIN documents d ON d.id=p.slot
             WHERE p.alias<>?1 AND (p.subject=?2 OR EXISTS(SELECT 1 FROM json_each(d.body) c
             WHERE json_extract(c.value,'$.name')='__pus' AND json_extract(c.value,'$.value')=?3)) LIMIT 1",
            params![name,verified_subject,primary],|r|r.get::<_,String>(0)
        ).optional().map_err(db_error)?;
        if let Some(alias) = duplicate {
            return Err(Fault::new(
                "ACCOUNT_ALREADY_STORED",
                "account",
                &format!("This Quark session is already stored as {alias}"),
            ));
        }
        let key = slot(&name);
        tx.execute(
            "INSERT OR REPLACE INTO documents(id,body) VALUES(?1,?2)",
            params![key, serde_json::to_string(cookies).map_err(db_error)?],
        )
        .map_err(db_error)?;
        let active: bool = tx
            .query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM quark_profiles WHERE active=1)",
                [],
                |r| r.get(0),
            )
            .map_err(db_error)?;
        tx.execute("INSERT INTO quark_profiles(id,alias,slot,active,member,subject) VALUES(?1,?2,?3,?4,?5,?6) ON CONFLICT(alias) DO UPDATE SET id=excluded.id,member=excluded.member,subject=excluded.subject",params![id,name,key,active,tier,verified_subject]).map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        drop(conn);
        self.named_account("quark", &name)?
            .site_session_status("quark")
    }
    pub(crate) fn clear_quark_session(&self) -> Result<Value, Fault> {
        let (col, value) = criteria(&self.quark_selector);
        let mut conn = self.store.conn.lock().map_err(db_error)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(db_error)?;
        tx.execute(
            &format!(
                "DELETE FROM documents WHERE id IN (SELECT slot FROM quark_profiles WHERE {col}=?1)"
            ),
            [value],
        )
        .map_err(db_error)?;
        tx.execute(
            &format!("DELETE FROM quark_profiles WHERE {col}=?1"),
            [value],
        )
        .map_err(db_error)?;
        tx.execute("UPDATE quark_profiles SET active=1 WHERE NOT EXISTS(SELECT 1 FROM quark_profiles WHERE active=1) AND alias=(SELECT min(alias) FROM quark_profiles)",[]).map_err(db_error)?;
        tx.commit().map_err(db_error)?;
        drop(conn);
        self.site_session_status("quark")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn cookie(value: &str) -> SessionCookie {
        SessionCookie {
            name: "__pus".into(),
            value: value.into(),
            domain: ".quark.cn".into(),
            path: "/".into(),
            secure: true,
            expires: None,
            http_only: true,
        }
    }
    #[test]
    fn old_snapshot_becomes_default_and_switch_does_not_retarget_old_bindings() {
        let temp = tempfile::tempdir().unwrap();
        let old = Engine::open(temp.path()).unwrap();
        old.store
            .put_document("site-session:quark", &vec![cookie("synthetic-a")])
            .unwrap();
        drop(old);
        let engine = Engine::open(temp.path()).unwrap();
        let start = engine.selected_quark().unwrap().unwrap();
        assert_eq!(start.id, LEGACY_ID);
        assert_eq!(start.name, "default");
        let pinned = engine.pinned_quark(&start.id);
        let second = engine.named_account("quark", "会员").unwrap();
        second
            .import_site_session("quark", vec![cookie("synthetic-b")])
            .unwrap();
        assert_eq!(
            engine.quark_accounts().unwrap()["accounts"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(engine.quark_cookie().unwrap(), "__pus=synthetic-a");
        engine.use_quark_account("会员").unwrap();
        let reopened = Engine::open(temp.path()).unwrap();
        assert_eq!(reopened.quark_cookie().unwrap(), "__pus=synthetic-b");
        assert_eq!(pinned.quark_cookie().unwrap(), "__pus=synthetic-a");
        assert!(engine.use_quark_account("missing").is_err());
        assert_eq!(engine.quark_cookie().unwrap(), "__pus=synthetic-b");
        assert_eq!(
            second
                .import_site_session("quark", vec![cookie("synthetic-a")])
                .unwrap_err()
                .code,
            "ACCOUNT_ALREADY_STORED"
        );
        assert_eq!(second.quark_cookie().unwrap(), "__pus=synthetic-b");
        let list = engine.quark_accounts().unwrap().to_string();
        assert!(!list.contains("synthetic"));
        engine
            .named_account("quark", "default")
            .unwrap()
            .import_site_session("quark", vec![cookie("different-grant")])
            .unwrap();
        assert_eq!(
            pinned.quark_cookie().unwrap_err().code,
            "ACCOUNT_UNAVAILABLE"
        );
        second.clear_site_session("quark").unwrap();
        assert_eq!(engine.quark_cookie().unwrap(), "__pus=different-grant");
    }
    #[test]
    fn stale_remote_check_cannot_overwrite_a_replaced_account() {
        let temp = tempfile::tempdir().unwrap();
        let engine = Engine::open(temp.path()).unwrap();
        let profile = engine.named_account("quark", "personal").unwrap();
        profile
            .save_quark_session(&[cookie("x")], Some("VIP"), Some("a"))
            .unwrap();
        let id = profile.selected_quark().unwrap().unwrap().id;
        profile
            .save_quark_session(&[cookie("y")], Some("SUPER_VIP"), Some("a"))
            .unwrap();
        assert_eq!(profile.selected_quark().unwrap().unwrap().id, id);
        profile
            .save_quark_session(&[cookie("z")], Some("NORMAL"), Some("b"))
            .unwrap();
        let p = engine.pinned_quark(&id);
        assert!(
            p.save_quark_session(&[cookie("x")], Some("VIP"), Some("a"))
                .is_err()
        );
        assert_eq!(profile.quark_cookie().unwrap(), "__pus=z");
        assert_eq!(
            profile.site_session_status("quark").unwrap()["member_type"],
            "NORMAL"
        );
    }
}
