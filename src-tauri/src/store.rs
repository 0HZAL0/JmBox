//! 本地数据：SQLite（WAL）承载书架 / 历史 / 章节进度 / 搜索历史。

use std::path::Path;

use tokio_rusqlite::Connection;
use serde::Serialize;
use tokio_rusqlite::rusqlite::{self, OptionalExtension, TransactionBehavior, params};

use crate::api::AlbumBrief;
use crate::error::AppError;

/// 搜索历史保留上限。
const MAX_SEARCH_HISTORY: usize = 20;

pub struct Store {
    conn: Connection,
}

#[derive(Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ReaderPosition {
    pub chapter_id: u32,
    pub page: u32,
}

#[derive(Clone, Copy)]
pub enum Shelf {
    Bookshelf,
    History,
}

impl Shelf {
    fn kind(self) -> &'static str {
        match self {
            Self::Bookshelf => "bookshelf",
            Self::History => "history",
        }
    }
}

impl Store {
    /// 打开数据库并建表。
    pub async fn open(path: &Path) -> Result<Self, AppError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| AppError::db(format!("创建数据目录失败：{error}")))?;
        }
        let conn = Connection::open(path)
            .await
            .map_err(|error| AppError::db(format!("打开数据库失败：{error}")))?;
        conn.call(|conn| {
            conn.execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA synchronous  = NORMAL;
                 PRAGMA busy_timeout = 5000;
                 PRAGMA foreign_keys = ON;

                 CREATE TABLE IF NOT EXISTS shelf (
                   kind     TEXT    NOT NULL CHECK (kind IN ('bookshelf', 'history')),
                   album_id INTEGER NOT NULL,
                   name     TEXT    NOT NULL,
                   author   TEXT    NOT NULL,
                   position INTEGER NOT NULL,
                   PRIMARY KEY (kind, album_id)
                 );

                 CREATE INDEX IF NOT EXISTS shelf_order ON shelf (kind, position DESC);

                 CREATE TABLE IF NOT EXISTS progress (
                   album_id   INTEGER PRIMARY KEY,
                   chapter_id INTEGER NOT NULL,
                   updated_at INTEGER NOT NULL,
                   page       INTEGER NOT NULL DEFAULT 0
                 );

                 CREATE TABLE IF NOT EXISTS reader_bookmarks (
                   album_id INTEGER NOT NULL,
                   chapter_id INTEGER NOT NULL,
                   page INTEGER NOT NULL,
                   PRIMARY KEY(album_id, chapter_id, page)
                 );

                 CREATE TABLE IF NOT EXISTS downloads (
                   album INTEGER NOT NULL, title TEXT NOT NULL, chapter INTEGER NOT NULL,
                   label TEXT NOT NULL, position INTEGER NOT NULL, manifest TEXT,
                   done INTEGER NOT NULL DEFAULT 0, total INTEGER NOT NULL DEFAULT 0,
                   status TEXT NOT NULL DEFAULT 'queued', error TEXT,
                   queue_order INTEGER NOT NULL DEFAULT 0,
                   PRIMARY KEY(album, chapter)
                 );

                 CREATE TABLE IF NOT EXISTS download_read_chapters (
                   album INTEGER NOT NULL, chapter INTEGER NOT NULL,
                   PRIMARY KEY(album, chapter)
                 );
                 CREATE TABLE IF NOT EXISTS download_settings (
                   key TEXT PRIMARY KEY, value INTEGER NOT NULL
                 );

                 CREATE TABLE IF NOT EXISTS search_history (
                   keyword    TEXT    PRIMARY KEY,
                   created_at INTEGER NOT NULL
                 );",
            )?;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let reader_page_exists = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('progress') WHERE name='page')",
                [],
                |row| row.get::<_, bool>(0),
            )?;
            if !reader_page_exists {
                tx.execute("ALTER TABLE progress ADD COLUMN page INTEGER NOT NULL DEFAULT 0", [])?;
            }
            let queue_order_exists = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM pragma_table_info('downloads') WHERE name='queue_order')",
                [],
                |row| row.get::<_, bool>(0),
            )?;
            if !queue_order_exists {
                tx.execute("ALTER TABLE downloads ADD COLUMN queue_order INTEGER NOT NULL DEFAULT 0", [])?;
            }
            tx.execute("UPDATE downloads SET status='paused' WHERE status IN ('queued','running')", [])?;
            tx.commit()
        })
        .await
        .map_err(db)?;
        Ok(Self { conn })
    }

    // ---- 书架 / 历史 ----

    pub async fn shelf(&self, shelf: Shelf) -> Result<Vec<AlbumBrief>, AppError> {
        let kind = shelf.kind();
        self.call(move |conn| {
            let mut stmt =
                conn.prepare("SELECT album_id, name, author FROM shelf WHERE kind = ?1 ORDER BY position DESC")?;
            let rows = stmt.query_map([kind], |row| {
                Ok(AlbumBrief {
                    id: row.get::<_, i64>(0)? as u32,
                    name: row.get(1)?,
                    author: row.get(2)?,
                })
            })?;
            rows.collect()
        })
        .await
    }

    /// 新加入置顶；重复加入即移到顶部。
    pub async fn shelf_upsert(&self, shelf: Shelf, album: AlbumBrief) -> Result<(), AppError> {
        let kind = shelf.kind();
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO shelf (kind, album_id, name, author, position)
                 VALUES (?1, ?2, ?3, ?4,
                         (SELECT COALESCE(MAX(position), 0) + 1 FROM shelf WHERE kind = ?1))
                 ON CONFLICT(kind, album_id) DO UPDATE SET
                   name     = excluded.name,
                   author   = excluded.author,
                   position = excluded.position",
                params![kind, i64::from(album.id), album.name, album.author],
            )?;
            Ok(())
        })
        .await
    }

    /// 移除历史时一并清掉章节进度。
    pub async fn shelf_remove(&self, shelf: Shelf, ids: &[u32]) -> Result<(), AppError> {
        if ids.is_empty() {
            return Ok(());
        }
        let kind = shelf.kind();
        let clear_progress = matches!(shelf, Shelf::History);
        let ids: Vec<i64> = ids.iter().map(|id| i64::from(*id)).collect();
        self.call(move |conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare("DELETE FROM shelf WHERE kind = ?1 AND album_id = ?2")?;
                let mut clear = tx.prepare("DELETE FROM progress WHERE album_id = ?1")?;
                for id in &ids {
                    stmt.execute(params![kind, id])?;
                    if clear_progress {
                        clear.execute(params![id])?;
                    }
                }
            }
            tx.commit()
        })
        .await
    }

    /// 只查书架。
    pub async fn contains(&self, album_id: u32) -> Result<bool, AppError> {
        self.call(move |conn| {
            conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM shelf WHERE kind = 'bookshelf' AND album_id = ?1)",
                params![i64::from(album_id)],
                |row| row.get(0),
            )
        })
        .await
    }

    // ---- 阅读进度与书签 ----

    pub async fn progress(&self, album_id: u32) -> Result<Option<u32>, AppError> {
        self.reader_position(album_id).await.map(|position| position.map(|item| item.chapter_id))
    }

    pub async fn reader_position(&self, album_id: u32) -> Result<Option<ReaderPosition>, AppError> {
        self.call(move |conn| {
            conn.query_row(
                "SELECT chapter_id, page FROM progress WHERE album_id = ?1",
                [album_id],
                |row| Ok(ReaderPosition { chapter_id: row.get(0)?, page: row.get(1)? }),
            )
            .optional()
        })
        .await
    }

    pub async fn save_progress(&self, album_id: u32, chapter_id: u32) -> Result<(), AppError> {
        self.save_reader_position(album_id, chapter_id, 0).await
    }

    pub async fn save_reader_position(&self, album_id: u32, chapter_id: u32, page: u32) -> Result<(), AppError> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_secs() as i64);
        self.call(move |conn| {
            conn.execute(
                "INSERT INTO progress (album_id, chapter_id, page, updated_at) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(album_id) DO UPDATE SET
                   chapter_id = excluded.chapter_id,
                   page = excluded.page,
                   updated_at = excluded.updated_at",
                params![album_id, chapter_id, page, now],
            )?;
            Ok(())
        })
        .await
    }

    pub async fn reader_bookmarks(&self, album_id: u32) -> Result<Vec<ReaderPosition>, AppError> {
        self.call(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT chapter_id, page FROM reader_bookmarks WHERE album_id = ?1 ORDER BY chapter_id, page",
            )?;
            let rows = stmt.query_map([album_id], |row| Ok(ReaderPosition { chapter_id: row.get(0)?, page: row.get(1)? }))?;
            rows.collect()
        })
        .await
    }

    pub async fn set_reader_bookmark(
        &self, album_id: u32, chapter_id: u32, page: u32, bookmarked: bool,
    ) -> Result<(), AppError> {
        self.call(move |conn| {
            let sql = if bookmarked {
                "INSERT INTO reader_bookmarks (album_id, chapter_id, page) VALUES (?1, ?2, ?3) ON CONFLICT DO NOTHING"
            } else {
                "DELETE FROM reader_bookmarks WHERE album_id = ?1 AND chapter_id = ?2 AND page = ?3"
            };
            conn.execute(sql, params![album_id, chapter_id, page])?;
            Ok(())
        })
        .await
    }

    // ---- 搜索历史 ----

    pub async fn search_history(&self) -> Result<Vec<String>, AppError> {
        self.call(|conn| {
            let mut stmt = conn.prepare("SELECT keyword FROM search_history ORDER BY created_at DESC")?;
            let rows = stmt.query_map([], |row| row.get(0))?;
            rows.collect()
        })
        .await
    }

    /// 空词忽略；超过上限的旧词在同一事务里删掉。
    pub async fn add_search_history(&self, keyword: &str) -> Result<(), AppError> {
        let keyword = keyword.trim().to_owned();
        if keyword.is_empty() {
            return Ok(());
        }
        self.call(move |conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO search_history (keyword, created_at)
                 VALUES (?1, (SELECT COALESCE(MAX(created_at), 0) + 1 FROM search_history))
                 ON CONFLICT(keyword) DO UPDATE SET created_at = excluded.created_at",
                params![keyword],
            )?;
            tx.execute(
                "DELETE FROM search_history WHERE keyword NOT IN (
                   SELECT keyword FROM search_history ORDER BY created_at DESC LIMIT ?1
                 )",
                params![MAX_SEARCH_HISTORY as i64],
            )?;
            tx.commit()
        })
        .await
    }

    pub async fn remove_search_history(&self, keyword: &str) -> Result<(), AppError> {
        let keyword = keyword.to_owned();
        self.call(move |conn| {
            conn.execute("DELETE FROM search_history WHERE keyword = ?1", params![keyword])?;
            Ok(())
        })
        .await
    }

    pub async fn clear_search_history(&self) -> Result<(), AppError> {
        self.call(|conn| {
            conn.execute("DELETE FROM search_history", [])?;
            Ok(())
        })
        .await
    }

    // ---- 内部 ----

    pub(crate) async fn call<T, F>(&self, f: F) -> Result<T, AppError>
    where
        T: Send + 'static,
        F: FnOnce(&mut rusqlite::Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        self.conn.call(f).await.map_err(db)
    }
}

fn db(error: tokio_rusqlite::Error) -> AppError {
    AppError::db(format!("本地存储失败：{error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn migrating_legacy_database_preserves_reading_position_and_downloads() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("jmbox.db");
        {
            let legacy = rusqlite::Connection::open(&file)?;
            legacy.execute_batch(
                "CREATE TABLE progress (album_id INTEGER PRIMARY KEY, chapter_id INTEGER NOT NULL, updated_at INTEGER NOT NULL);
                 INSERT INTO progress VALUES (70, 71, 100);
                 CREATE TABLE downloads (
                   album INTEGER NOT NULL, title TEXT NOT NULL, chapter INTEGER NOT NULL,
                   label TEXT NOT NULL, position INTEGER NOT NULL, manifest TEXT,
                   done INTEGER NOT NULL DEFAULT 0, total INTEGER NOT NULL DEFAULT 0,
                   status TEXT NOT NULL DEFAULT 'queued', error TEXT,
                   PRIMARY KEY(album, chapter)
                 );
                 INSERT INTO downloads (album,title,chapter,label,position,status,done,total)
                   VALUES (70,'样本',71,'第 1 话',0,'running',2,5)",
            )?;
        }

        let store = Store::open(&file).await?;
        let position = store.reader_position(70).await?.expect("旧进度应当保留");
        assert_eq!((position.chapter_id, position.page), (71, 0));
        let download = store.call(|db| {
            db.query_row("SELECT status,done,total,queue_order FROM downloads", [], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, u32>(1)?, row.get::<_, u32>(2)?, row.get::<_, u32>(3)?))
            })
        }).await?;
        assert_eq!(download, ("paused".to_owned(), 2, 5, 0));

        store.save_reader_position(70, 71, 4).await?;
        store.set_reader_bookmark(70, 71, 4, true).await?;
        drop(store);
        let reopened = Store::open(&file).await?;
        let position = reopened.reader_position(70).await?.expect("页级进度应当保留");
        assert_eq!(position.page, 4);
        assert_eq!(reopened.reader_bookmarks(70).await?[0].page, 4);
        Ok(())
    }
}
