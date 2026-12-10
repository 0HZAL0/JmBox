//! 使用带版本的 JSON 导出和合并本地收藏、阅读记录及偏好。

use std::collections::HashSet;
use std::hash::Hash;
use std::io::{Read, Write};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tauri_plugin_dialog::{DialogExt, FilePath};
#[cfg(target_os = "android")]
use tauri_plugin_fs::{FsExt, OpenOptions};
use tokio_rusqlite::rusqlite::{self, Row, Transaction, params};

use crate::api::AlbumBrief;
use crate::error::{AppError, CmdResult};
use crate::state;

const FORMAT: &str = "jmbox-backup";
const VERSION: u32 = 1;
const MAX_BYTES: usize = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "lowercase")]
enum BackupTheme {
    System,
    Light,
    Dark,
}

#[derive(Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "kebab-case")]
enum BackupReaderMode {
    Scroll,
    Single,
    Spread,
    SingleRtl,
    SpreadRtl,
}

#[derive(Serialize, Deserialize, specta::Type)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackupSettings {
    theme: BackupTheme,
    reader_mode: BackupReaderMode,
    auto_checkin: bool,
}

#[derive(Default, Serialize, specta::Type)]
pub struct BackupCounts {
    bookshelf: u32,
    history: u32,
    progress: u32,
    bookmarks: u32,
}

#[derive(Serialize, specta::Type)]
pub struct BackupRestore {
    counts: BackupCounts,
    settings: BackupSettings,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BackupProgress {
    album_id: u32,
    chapter_id: u32,
    page: u32,
    updated_at: i64,
}

#[derive(Serialize, Deserialize, Hash, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BackupBookmark {
    album_id: u32,
    chapter_id: u32,
    page: u32,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Backup {
    format: String,
    version: u32,
    bookshelf: Vec<AlbumBrief>,
    history: Vec<AlbumBrief>,
    progress: Vec<BackupProgress>,
    bookmarks: Vec<BackupBookmark>,
    settings: BackupSettings,
}

#[derive(Deserialize)]
struct Header {
    format: String,
    version: u32,
}

#[tauri::command]
#[specta::specta]
pub async fn backup_export(
    app: AppHandle,
    settings: BackupSettings,
) -> CmdResult<Option<BackupCounts>> {
    let backup = state(&app)
        .store
        .call(move |db| {
            let tx = db.transaction()?;
            let backup = Backup {
                format: FORMAT.to_owned(),
                version: VERSION,
                bookshelf: read_shelf(&tx, "bookshelf")?,
                history: read_shelf(&tx, "history")?,
                progress: read_rows(
                    &tx,
                    "SELECT album_id, chapter_id, page, updated_at FROM progress ORDER BY album_id",
                    |row| {
                        Ok(BackupProgress {
                            album_id: row.get(0)?,
                            chapter_id: row.get(1)?,
                            page: row.get(2)?,
                            updated_at: row.get(3)?,
                        })
                    },
                )?,
                bookmarks: read_rows(
                    &tx,
                    "SELECT album_id, chapter_id, page FROM reader_bookmarks ORDER BY album_id, chapter_id, page",
                    |row| {
                        Ok(BackupBookmark {
                            album_id: row.get(0)?,
                            chapter_id: row.get(1)?,
                            page: row.get(2)?,
                        })
                    },
                )?,
                settings,
            };
            tx.commit()?;
            Ok(backup)
        })
        .await?;

    tauri::async_runtime::spawn_blocking(move || {
        let data = serde_json::to_vec(&backup)
            .map_err(|error| AppError::internal(format!("生成备份失败：{error}")))?;
        check_size(data.len())?;
        let Some(target) = app
            .dialog()
            .file()
            .set_title("导出 JmBox 备份")
            .add_filter("JSON 备份", &["json"])
            .set_file_name("jmbox-backup.json")
            .blocking_save_file()
        else {
            return Ok(None);
        };

        write_backup(&app, target, &data)
            .map_err(|error| AppError::internal(format!("写入备份失败：{error}")))?;
        // 导出大小受 MAX_BYTES 限制，因此实际行数小于 u32 上限。
        Ok(Some(BackupCounts {
            bookshelf: backup.bookshelf.len() as u32,
            history: backup.history.len() as u32,
            progress: backup.progress.len() as u32,
            bookmarks: backup.bookmarks.len() as u32,
        }))
    })
    .await
    .map_err(|error| AppError::internal(format!("导出备份失败：{error}")))?
}

#[tauri::command]
#[specta::specta]
pub async fn backup_import(app: AppHandle) -> CmdResult<Option<BackupRestore>> {
    let picker_app = app.clone();
    let backup = tauri::async_runtime::spawn_blocking(move || -> CmdResult<Option<Backup>> {
        let picker = picker_app.dialog().file().set_title("选择 JmBox 备份");
        // Android 文档提供商可能把 JSON 标为通用文件。读取后统一验证格式。
        #[cfg(not(target_os = "android"))]
        let picker = picker.add_filter("JSON 备份", &["json"]);
        let Some(source) = picker.blocking_pick_file() else {
            return Ok(None);
        };
        let data = read_backup(&picker_app, source)
            .map_err(|error| AppError::internal(format!("读取备份失败：{error}")))?;
        decode(&data).map(Some)
    })
    .await
    .map_err(|error| AppError::internal(format!("导入备份失败：{error}")))??;

    let Some(backup) = backup else {
        return Ok(None);
    };
    state(&app)
        .store
        .call(move |db| merge(db, backup))
        .await
        .map(Some)
}

fn read_shelf(db: &rusqlite::Connection, kind: &str) -> rusqlite::Result<Vec<AlbumBrief>> {
    db.prepare(
        "SELECT album_id, name, author FROM shelf WHERE kind = ?1 ORDER BY position DESC, album_id",
    )?
    .query_map([kind], |row| {
        Ok(AlbumBrief {
            id: row.get(0)?,
            name: row.get(1)?,
            author: row.get(2)?,
        })
    })?
    .collect()
}

fn read_rows<T>(
    db: &rusqlite::Connection,
    sql: &str,
    read: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
) -> rusqlite::Result<Vec<T>> {
    db.prepare(sql)?.query_map([], read)?.collect()
}

fn write_backup(app: &AppHandle, target: FilePath, data: &[u8]) -> anyhow::Result<()> {
    #[cfg(not(target_os = "android"))]
    {
        let _ = app;
        let path = target.into_path()?;
        let parent = path
            .parent()
            .ok_or_else(|| anyhow::anyhow!("无效的保存位置"))?;
        let is_json = path
            .extension()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(|extension| extension.eq_ignore_ascii_case("json"));
        if !is_json {
            anyhow::bail!("备份文件名须以 .json 结尾");
        }

        let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
        tmp.write_all(data)?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
    }
    #[cfg(target_os = "android")]
    {
        let mut opts = OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        let mut output = app.fs().open(target, opts)?;
        output.write_all(data)?;
        output.flush()?;
    }
    Ok(())
}

fn read_backup(app: &AppHandle, source: FilePath) -> anyhow::Result<Vec<u8>> {
    #[cfg(not(target_os = "android"))]
    let file = {
        let _ = app;
        std::fs::File::open(source.into_path()?)?
    };
    #[cfg(target_os = "android")]
    let file = {
        let mut opts = OpenOptions::new();
        opts.read(true);
        app.fs().open(source, opts)?
    };

    let mut data = Vec::new();
    file.take(MAX_BYTES as u64 + 1).read_to_end(&mut data)?;
    Ok(data)
}

fn check_size(size: usize) -> CmdResult<()> {
    if size > MAX_BYTES {
        return Err(AppError::decode("备份文件超过 64 MiB"));
    }
    Ok(())
}

fn decode(data: &[u8]) -> CmdResult<Backup> {
    check_size(data.len())?;
    let invalid_json = |error| AppError::decode(format!("备份文件格式无效：{error}"));
    let header: Header = serde_json::from_slice(data).map_err(invalid_json)?;
    if header.format != FORMAT {
        return Err(AppError::decode("请选择 JmBox 导出的备份文件"));
    }
    if header.version != VERSION {
        return Err(AppError::decode(format!(
            "当前版本不支持版本 {} 的备份文件",
            header.version
        )));
    }
    let backup: Backup = serde_json::from_slice(data).map_err(invalid_json)?;
    validate_unique(backup.bookshelf.iter().map(|row| row.id), "书架")?;
    validate_unique(backup.history.iter().map(|row| row.id), "阅读历史")?;
    validate_unique(backup.progress.iter().map(|row| row.album_id), "阅读进度")?;
    validate_unique(backup.bookmarks.iter(), "页书签")?;
    if backup.progress.iter().any(|row| row.updated_at < 0) {
        return Err(AppError::decode("备份文件中的阅读进度时间无效"));
    }
    Ok(backup)
}

fn validate_unique<T: Hash + Eq>(keys: impl IntoIterator<Item = T>, label: &str) -> CmdResult<()> {
    let mut seen = HashSet::new();
    if keys.into_iter().any(|key| !seen.insert(key)) {
        return Err(AppError::decode(format!("备份文件中的{label}包含重复条目")));
    }
    Ok(())
}

fn merge(db: &mut rusqlite::Connection, backup: Backup) -> rusqlite::Result<BackupRestore> {
    let tx = db.transaction()?;
    let mut counts = BackupCounts {
        bookshelf: merge_shelf(&tx, "bookshelf", &backup.bookshelf)?,
        history: merge_shelf(&tx, "history", &backup.history)?,
        ..BackupCounts::default()
    };
    {
        let mut stmt = tx.prepare(
            "INSERT INTO progress (album_id, chapter_id, page, updated_at) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(album_id) DO UPDATE SET chapter_id = excluded.chapter_id,
                 page = excluded.page, updated_at = excluded.updated_at
             WHERE excluded.updated_at > progress.updated_at",
        )?;
        for row in backup.progress {
            counts.progress += stmt.execute(params![
                row.album_id,
                row.chapter_id,
                row.page,
                row.updated_at
            ])? as u32;
        }
    }
    {
        let mut stmt = tx.prepare(
            "INSERT INTO reader_bookmarks (album_id, chapter_id, page) VALUES (?1, ?2, ?3)
             ON CONFLICT(album_id, chapter_id, page) DO NOTHING",
        )?;
        for row in backup.bookmarks {
            counts.bookmarks +=
                stmt.execute(params![row.album_id, row.chapter_id, row.page])? as u32;
        }
    }
    tx.commit()?;
    Ok(BackupRestore {
        counts,
        settings: backup.settings,
    })
}

fn merge_shelf(tx: &Transaction<'_>, kind: &str, albums: &[AlbumBrief]) -> rusqlite::Result<u32> {
    let mut position: i64 = tx.query_row(
        "SELECT COALESCE(MIN(position), 0) FROM shelf WHERE kind = ?1",
        [kind],
        |row| row.get(0),
    )?;
    let mut stmt = tx.prepare(
        "INSERT INTO shelf (kind, album_id, name, author, position) VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(kind, album_id) DO NOTHING",
    )?;
    let mut count = 0;
    for album in albums {
        let next = position
            .checked_sub(1)
            .ok_or(rusqlite::Error::InvalidQuery)?;
        if stmt.execute(params![kind, album.id, album.name, album.author, next])? == 1 {
            position = next;
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    const BACKUP: &str = r#"{
      "format": "jmbox-backup",
      "version": 1,
      "bookshelf": [
        {"id": 1, "name": "备份专辑", "author": ""},
        {"id": 2, "name": "第二本", "author": ""}
      ],
      "history": [{"id": 2, "name": "第二本", "author": ""}],
      "progress": [
        {"albumId": 1, "chapterId": 10, "page": 7, "updatedAt": 10},
        {"albumId": 2, "chapterId": 20, "page": 5, "updatedAt": 15}
      ],
      "bookmarks": [{"albumId": 2, "chapterId": 20, "page": 9}],
      "settings": {"theme": "dark", "readerMode": "single-rtl", "autoCheckin": false}
    }"#;

    #[test]
    fn rejects_unsupported_version_and_invalid_settings() {
        for data in [
            BACKUP.replace(r#""version": 1"#, r#""version": 2"#),
            BACKUP.replace("single-rtl", "invalid-mode"),
        ] {
            assert!(decode(data.as_bytes()).is_err());
        }
    }

    #[tokio::test]
    async fn merges_progress_and_bookmarks_idempotently_without_touching_downloads()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("library.db")).await?;
        store.call(|db| {
            db.execute_batch(
                "INSERT INTO shelf VALUES ('bookshelf', 1, '本机专辑', '', 1);
                 INSERT INTO progress (album_id, chapter_id, page, updated_at) VALUES (1, 10, 2, 20), (2, 20, 1, 5);
                 INSERT INTO downloads (album, title, chapter, label, position, status)
                 VALUES (2, '第二本', 20, '章节', 0, 'completed');",
            )?;
            let applied = merge(db, decode(BACKUP.as_bytes()).expect("测试备份须有效"))?;
            let repeated = merge(db, decode(BACKUP.as_bytes()).expect("测试备份须有效"))?;
            let shelf = read_shelf(db, "bookshelf")?;
            let pages = read_rows(db, "SELECT page FROM progress ORDER BY album_id", |row| row.get::<_, u32>(0))?;
            let status: String = db.query_row("SELECT status FROM downloads", [], |row| row.get(0))?;

            assert_eq!(shelf.iter().map(|album| album.id).collect::<Vec<_>>(), [1, 2]);
            assert_eq!(shelf[0].name, "本机专辑");
            assert_eq!(pages, [2, 5]);
            assert_eq!(status, "completed");
            assert_eq!((applied.counts.bookshelf, applied.counts.history, applied.counts.progress, applied.counts.bookmarks), (1, 1, 1, 1));
            assert_eq!((repeated.counts.bookshelf, repeated.counts.history, repeated.counts.progress, repeated.counts.bookmarks), (0, 0, 0, 0));
            Ok(())
        }).await?;
        Ok(())
    }

    #[tokio::test]
    async fn rolls_back_when_last_table_fails() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("library.db")).await?;
        let backup = decode(BACKUP.as_bytes())?;
        store
            .call(move |db| {
                db.execute_batch(
                    "CREATE TRIGGER reject_bookmarks BEFORE INSERT ON reader_bookmarks
                 BEGIN SELECT RAISE(ABORT, '拒绝插入'); END;",
                )?;
                assert!(merge(db, backup).is_err());
                let count: u32 = db.query_row(
                    "SELECT (SELECT COUNT(*) FROM shelf) + (SELECT COUNT(*) FROM progress)",
                    [],
                    |row| row.get(0),
                )?;
                assert_eq!(count, 0);
                Ok(())
            })
            .await?;
        Ok(())
    }
}
