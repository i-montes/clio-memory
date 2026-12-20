use rusqlite::Connection;

use crate::error::{Error, Result};

pub(crate) use crate::sql::VERSION;
use crate::sql::{DDL, SECTOR_TABLES, V1_TO_V2, V2_TABLES, V2_TO_V3};

/// Creates the schema on a fresh file and upgrades an older one; refuses files written by a newer
/// version.
pub fn init(conn: &mut Connection) -> Result<()> {
    let found: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if found > VERSION {
        return Err(Error::SchemaTooNew(found));
    }
    if found < VERSION {
        // One transaction: an upgrade that fails leaves the file as it was.
        let tx = conn.transaction()?;
        match found {
            0 => {
                tx.execute_batch(DDL)?;
                tx.execute_batch(V2_TABLES)?;
            }
            1 => {
                tx.execute_batch(V1_TO_V2)?;
                tx.execute_batch(V2_TABLES)?;
            }
            _ => {}
        }
        tx.execute_batch(V2_TO_V3)?;
        tx.pragma_update(None, "user_version", VERSION)?;
        tx.commit()?;
    }
    conn.execute_batch(SECTOR_TABLES)?;
    Ok(())
}
