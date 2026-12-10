use std::collections::HashSet;
use std::future::Future;
#[cfg(target_os = "android")]
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;
#[cfg(target_os = "android")]
use tauri_plugin_fs::{FsExt, OpenOptions};
use tokio::sync::{Notify, RwLock};
use tokio_rusqlite::rusqlite::{OptionalExtension, params};

use crate::error::{AppError, CmdResult};
use crate::store::Store;
use crate::{data_dir, media, pdf, state};

const AUTO_CLEANUP: &str = "auto_cleanup_read";

#[derive(Deserialize, specta::Type)]
pub struct Selection {
    pub id: u32,
    pub label: String,
    pub position: u32,
}

#[derive(Serialize, specta::Type)]
pub struct Download {
    pub album: u32,
    pub title: String,
    pub chapter: u32,
    pub label: String,
    pub position: u32,
    pub status: String,
    pub done: u32,
    pub total: u32,
    pub error: Option<String>,
    pub read: bool,
}

struct Job {
    album: u32,
    chapter: u32,
    manifest: Option<String>,
}

fn chapter_dir(root: &Path, album: u32, chapter: u32) -> PathBuf {
    root.join("downloads")
        .join(album.to_string())
        .join(chapter.to_string())
}

pub(crate) fn page_path(
    app: &AppHandle,
    album: u32,
    chapter: u32,
    page: u32,
) -> CmdResult<PathBuf> {
    Ok(chapter_dir(&data_dir(app)?, album, chapter).join(page.to_string()))
}

#[tauri::command]
#[specta::specta]
pub async fn download_list(app: AppHandle) -> CmdResult<Vec<Download>> {
    state(&app)
        .store
        .call(|db| {
            db.prepare(
                "SELECT album,title,chapter,label,position,status,done,total,error,
                    EXISTS(SELECT 1 FROM download_read_chapters AS r
                           WHERE r.album=d.album AND r.chapter=d.chapter)
                    FROM downloads AS d
                    ORDER BY status!='queued',
                             CASE WHEN status='queued' THEN queue_order END,
                             CASE WHEN status='queued' THEN d.rowid END,
                             album,position,chapter",
            )?
            .query_map([], |r| {
                Ok(Download {
                    album: r.get(0)?,
                    title: r.get(1)?,
                    chapter: r.get(2)?,
                    label: r.get(3)?,
                    position: r.get(4)?,
                    status: r.get(5)?,
                    done: r.get(6)?,
                    total: r.get(7)?,
                    error: r.get(8)?,
                    read: r.get(9)?,
                })
            })?
            .collect()
        })
        .await
}

#[tauri::command]
#[specta::specta]
pub async fn download_start(
    app: AppHandle,
    album: u32,
    title: String,
    chapters: Vec<Selection>,
) -> CmdResult<()> {
    state(&app).store.call(move |db| {
        let tx = db.transaction()?;
        for item in chapters {
            tx.execute("INSERT INTO downloads(album,title,chapter,label,position,queue_order)
                VALUES (?1,?2,?3,?4,?5,(SELECT COALESCE(MAX(queue_order),0)+1 FROM downloads WHERE status='queued'))
                ON CONFLICT(album,chapter) DO UPDATE SET status='queued',error=NULL,queue_order=excluded.queue_order
                WHERE status IN ('failed','paused')",params![album,title,item.id,item.label,item.position])?;
        }
        tx.commit()
    }).await?;
    tauri::async_runtime::spawn(async move {
        if let Err(error) = run_queue(&app).await {
            tracing::error!(%error, "下载队列出错");
        }
    });
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn download_pause(app: AppHandle, album: u32, chapter: u32) -> CmdResult<()> {
    let shared = state(&app);
    let _files = shared.download_files.write().await;
    let changed = pause_job(&shared.store, album, chapter).await?;
    if changed {
        shared.download_interrupt.notify_one();
    }
    Ok(())
}

async fn pause_job(store: &Store, album: u32, chapter: u32) -> CmdResult<bool> {
    let changed = store
        .call(move |db| {
            db.execute(
                "UPDATE downloads SET status='paused' WHERE album=?1 AND chapter=?2
             AND status IN ('queued','running')",
                [album, chapter],
            )
        })
        .await?;
    Ok(changed != 0)
}

#[tauri::command]
#[specta::specta]
pub async fn download_move(
    app: AppHandle,
    album: u32,
    chapter: u32,
    earlier: bool,
) -> CmdResult<()> {
    move_job(&state(&app).store, album, chapter, earlier).await
}

async fn move_job(store: &Store, album: u32, chapter: u32, earlier: bool) -> CmdResult<()> {
    store.call(move |db| {
        let tx = db.transaction()?;
        let mut queue = {
            let mut stmt = tx.prepare(
                "SELECT album,chapter FROM downloads WHERE status='queued' ORDER BY queue_order,rowid",
            )?;
            stmt.query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, u32>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?
        };
        let Some(index) = queue.iter().position(|item| *item == (album, chapter)) else {
            return Ok(());
        };
        let other = if earlier { index.checked_sub(1) } else { Some(index + 1) };
        let Some(other) = other.filter(|&other| other < queue.len()) else {
            return Ok(());
        };
        queue.swap(index, other);
        let mut stmt = tx.prepare(
            "UPDATE downloads SET queue_order=?1 WHERE album=?2 AND chapter=?3",
        )?;
        for (index, (album, chapter)) in queue.into_iter().enumerate() {
            stmt.execute(params![index as i64, album, chapter])?;
        }
        drop(stmt);
        tx.commit()
    }).await
}

#[tauri::command]
#[specta::specta]
pub async fn download_cancel(app: AppHandle, album: u32, chapter: u32) -> CmdResult<()> {
    let shared = state(&app);
    let _files = shared.download_files.write().await;
    if remove_job(&app, album, chapter, false).await? {
        return Ok(());
    }
    Err(AppError::image("任务已结束，请刷新下载列表"))
}

#[tauri::command]
#[specta::specta]
pub async fn download_delete(app: AppHandle, album: u32, chapter: u32) -> CmdResult<()> {
    let shared = state(&app);
    let _files = shared.download_files.write().await;
    remove_job(&app, album, chapter, true).await?;
    Ok(())
}

// 调用方持有文件写锁，覆盖状态变更和文件删除。
async fn remove_job(app: &AppHandle, album: u32, chapter: u32, ready: bool) -> CmdResult<bool> {
    let root = data_dir(app)?;
    let shared = state(app);
    let changed = shared
        .store
        .call(move |db| {
            db.execute(
                "UPDATE downloads SET status='removing', error=NULL WHERE album=?1 AND chapter=?2
             AND (status='removing' OR (?3 AND status='ready')
                  OR (NOT ?3 AND status IN ('queued','running','paused','failed')))",
                params![album, chapter, ready],
            )
        })
        .await?;
    if changed == 0 {
        return Ok(false);
    }
    shared.download_interrupt.notify_one();
    finish_removal(&shared.store, &root, album, chapter).await?;
    Ok(true)
}

async fn finish_removal(store: &Store, root: &Path, album: u32, chapter: u32) -> CmdResult<()> {
    let dir = chapter_dir(root, album, chapter);
    if let Err(error) = tokio::fs::remove_dir_all(&dir).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        let message = format!("删除下载文件失败：{error}");
        let recorded = message.clone();
        store
            .call(move |db| {
                db.execute(
                "UPDATE downloads SET error=?1 WHERE album=?2 AND chapter=?3 AND status='removing'",
                params![recorded, album, chapter],
            )
            })
            .await?;
        return Err(AppError::image(message));
    }
    store
        .call(move |db| {
            db.execute(
                "DELETE FROM downloads WHERE album=?1 AND chapter=?2 AND status='removing'",
                [album, chapter],
            )
        })
        .await?;
    Ok(())
}

pub(crate) async fn recover_removals(app: &AppHandle) -> CmdResult<()> {
    let root = data_dir(app)?;
    let shared = state(app);
    let _files = shared.download_files.write().await;
    let chapters: Vec<(u32, u32)> = shared
        .store
        .call(|db| {
            let mut stmt =
                db.prepare("SELECT album,chapter FROM downloads WHERE status='removing'")?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
        .await?;
    for (album, chapter) in chapters {
        if let Err(error) = finish_removal(&shared.store, &root, album, chapter).await {
            tracing::warn!(%error, album, chapter, "恢复下载清理失败");
        }
    }
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn download_cleanup_get(app: AppHandle) -> CmdResult<bool> {
    state(&app)
        .store
        .call(|db| {
            db.query_row(
                "SELECT value FROM download_settings WHERE key=?1",
                [AUTO_CLEANUP],
                |r| r.get(0),
            )
            .optional()
            .map(|value| value.unwrap_or(false))
        })
        .await
}

#[tauri::command]
#[specta::specta]
pub async fn download_cleanup_set(app: AppHandle, enabled: bool) -> CmdResult<()> {
    let shared = state(&app);
    let _files = shared.download_files.write().await;
    shared
        .store
        .call(move |db| {
            db.execute(
                "INSERT INTO download_settings(key,value) VALUES (?1,?2)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
                params![AUTO_CLEANUP, enabled],
            )
        })
        .await?;
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn download_cleanup_read(app: AppHandle) -> CmdResult<u32> {
    let shared = state(&app);
    let _files = shared.download_files.write().await;
    let chapters: Vec<(u32, u32)> = shared
        .store
        .call(|db| {
            let mut stmt = db.prepare(
                "SELECT d.album,d.chapter FROM downloads AS d JOIN download_read_chapters AS r
             ON r.album=d.album AND r.chapter=d.chapter WHERE d.status='ready'",
            )?;
            stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
                .collect()
        })
        .await?;
    let mut removed = 0;
    let mut failure = None;
    for (album, chapter) in chapters {
        match remove_job(&app, album, chapter, true).await {
            Ok(true) => removed += 1,
            Ok(false) => {}
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    failure.map_or(Ok(removed), Err)
}

#[tauri::command]
#[specta::specta]
pub async fn download_mark_read(app: AppHandle, album: u32, chapter: u32) -> CmdResult<()> {
    let shared = state(&app);
    let _files = shared.download_files.write().await;
    shared
        .store
        .call(move |db| {
            db.execute(
                "INSERT OR IGNORE INTO download_read_chapters(album,chapter) VALUES (?1,?2)",
                [album, chapter],
            )
        })
        .await?;
    if download_cleanup_get(app.clone()).await? {
        remove_job(&app, album, chapter, true).await?;
    }
    Ok(())
}

async fn claim_job(store: &Store) -> CmdResult<Option<Job>> {
    store
        .call(|db| {
            db.query_row(
                "UPDATE downloads SET status='running' WHERE rowid=(
             SELECT rowid FROM downloads WHERE status='queued' ORDER BY queue_order,rowid LIMIT 1
         ) RETURNING album,chapter,manifest",
                [],
                |r| {
                    Ok(Job {
                        album: r.get(0)?,
                        chapter: r.get(1)?,
                        manifest: r.get(2)?,
                    })
                },
            )
            .optional()
        })
        .await
}

async fn run_queue(app: &AppHandle) -> CmdResult<()> {
    let shared = state(app);
    let _worker = shared.download_queue.lock().await;
    let root = data_dir(app)?;
    while let Some(job) = claim_job(&shared.store).await? {
        let (album, chapter) = (job.album, job.chapter);
        let result = fetch_chapter(
            &root,
            &shared.store,
            &shared.api,
            &shared.download_files,
            &shared.download_interrupt,
            job,
        )
        .await;
        finish_job(&shared.store, album, chapter, result).await?;
    }
    Ok(())
}

async fn finish_job(
    store: &Store,
    album: u32,
    chapter: u32,
    result: CmdResult<()>,
) -> CmdResult<()> {
    let error = result.err().map(|e| e.to_string());
    let status = if error.is_some() { "failed" } else { "ready" };
    store.call(move |db| {
        db.execute(
            "UPDATE downloads SET status=?1,error=?2 WHERE album=?3 AND chapter=?4 AND status='running'",
            params![status, error, album, chapter],
        )
    }).await?;
    Ok(())
}

async fn is_running(store: &Store, album: u32, chapter: u32) -> CmdResult<bool> {
    store
        .call(move |db| {
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM downloads
                               WHERE album=?1 AND chapter=?2 AND status='running')",
                [album, chapter],
                |r| r.get(0),
            )
        })
        .await
}

async fn request_while_running<T>(
    store: &Store,
    interrupt: &Notify,
    album: u32,
    chapter: u32,
    request: impl Future<Output = CmdResult<T>>,
) -> CmdResult<Option<T>> {
    tokio::pin!(request);
    loop {
        if !is_running(store, album, chapter).await? {
            return Ok(None);
        }
        tokio::select! {
            result = &mut request => return result.map(Some),
            () = interrupt.notified() => {}
        }
    }
}

async fn fetch_chapter(
    root: &Path,
    store: &Store,
    api: &crate::api::JmService,
    files: &RwLock<()>,
    interrupt: &Notify,
    Job {
        album,
        chapter: id,
        manifest,
    }: Job,
) -> CmdResult<()> {
    let directory = chapter_dir(root, album, id);
    let (scramble, names): (u32, Vec<String>) = if let Some(json) = manifest {
        serde_json::from_str(&json).map_err(|e| AppError::db(e.to_string()))?
    } else {
        let Some(chapter) =
            request_while_running(store, interrupt, album, id, api.chapter(id)).await?
        else {
            return Ok(());
        };
        if chapter.images.is_empty() {
            return Err(AppError::image("本章没有图片"));
        }
        let total =
            u32::try_from(chapter.images.len()).map_err(|_| AppError::image("章节页数过多"))?;
        let json = serde_json::to_string(&(chapter.scramble_id, &chapter.images))
            .map_err(|e| AppError::db(e.to_string()))?;
        store.call(move |db| {
            db.execute(
                "UPDATE downloads SET manifest=?1,total=?2 WHERE album=?3 AND chapter=?4 AND status='running'",
                params![json, total, album, id],
            )
        }).await?;
        (chapter.scramble_id, chapter.images)
    };
    for (index, name) in names.iter().enumerate() {
        let path = directory.join(index.to_string());
        let bytes = if path.is_file() {
            None
        } else {
            let Some(bytes) =
                request_while_running(store, interrupt, album, id, api.photo(scramble, id, name))
                    .await?
            else {
                return Ok(());
            };
            Some(
                tokio::task::spawn_blocking(move || {
                    image::load_from_memory(&bytes).map_err(|e| AppError::image(e.to_string()))?;
                    Ok::<_, AppError>(bytes)
                })
                .await
                .map_err(|e| AppError::internal(e.to_string()))??,
            )
        };
        let _files = files.read().await;
        if !is_running(store, album, id).await? {
            return Ok(());
        }
        if let Some(bytes) = bytes {
            media::write_atomic(&path, &bytes).await?;
        }
        store
            .call(move |db| {
                db.execute(
                "UPDATE downloads SET done=?1 WHERE album=?2 AND chapter=?3 AND status='running'",
                params![(index + 1) as i64, album, id],
            )
            })
            .await?;
    }
    Ok(())
}

#[tauri::command]
#[specta::specta]
pub async fn download_export(app: AppHandle, album: u32, chapters: Vec<u32>) -> CmdResult<bool> {
    let files = state(&app).download_files.clone().read_owned().await;
    let mut ids: HashSet<_> = chapters.into_iter().collect();
    let mut paths = Vec::new();
    let mut title = String::new();
    for item in download_list(app.clone()).await? {
        if item.album == album && ids.remove(&item.chapter) {
            if item.status != "ready" {
                return Err(AppError::image("请选择已下载完成的章节"));
            }
            title = item.title;
            for page in 0..item.total {
                paths.push(page_path(&app, album, item.chapter, page)?);
            }
        }
    }
    if paths.is_empty() || !ids.is_empty() {
        return Err(AppError::image("找不到所选章节"));
    }
    tokio::task::spawn_blocking(move || -> anyhow::Result<bool> {
        let _files = files;
        let safe_title: String = title
            .chars()
            .take(80)
            .map(|c| {
                if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        let Some(target) = app
            .dialog()
            .file()
            .add_filter("PDF", &["pdf"])
            .set_file_name(format!("{safe_title}.pdf"))
            .blocking_save_file()
        else {
            return Ok(false);
        };
        #[cfg(not(target_os = "android"))]
        {
            let path = target.into_path()?;
            let parent = path
                .parent()
                .ok_or_else(|| anyhow::anyhow!("无效的保存位置"))?;
            let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
            pdf::write_book(tmp.as_file_mut(), &paths)?;
            tmp.as_file().sync_all()?;
            tmp.persist(path)?;
        }
        #[cfg(target_os = "android")]
        {
            let mut tmp = tempfile::tempfile_in(data_dir(&app)?)?;
            pdf::write_book(&mut tmp, &paths)?;
            tmp.rewind()?;
            let mut opts = OpenOptions::new();
            opts.write(true).create(true).truncate(true);
            let mut output = app.fs().open(target, opts)?;
            std::io::copy(&mut tmp, &mut output)?;
            output.flush()?;
        }
        Ok(true)
    })
    .await
    .map_err(|e| AppError::internal(e.to_string()))?
    .map_err(AppError::from)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::JmService;
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    #[tokio::test]
    async fn pausing_an_active_job_interrupts_its_request_and_ignores_completion()
    -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("library.db")).await?;
        store.call(|db| {
            db.execute(
                "INSERT INTO downloads(album,title,chapter,label,position) VALUES(1,'测试',2,'第一话',0)",
                [],
            )
        }).await?;
        let job = claim_job(&store).await?.expect("应能领取待下载任务");
        let interrupt = Notify::new();
        let (entered, active) = tokio::sync::oneshot::channel();
        let request = request_while_running(&store, &interrupt, job.album, job.chapter, async {
            let _ = entered.send(());
            std::future::pending::<CmdResult<()>>().await
        });
        let pause = async {
            active.await?;
            assert!(pause_job(&store, job.album, job.chapter).await?);
            interrupt.notify_one();
            Ok::<_, anyhow::Error>(())
        };
        let (result, paused) = tokio::time::timeout(std::time::Duration::from_secs(2), async {
            tokio::join!(request, pause)
        })
        .await?;
        paused?;
        assert_eq!(result?, None);
        finish_job(&store, job.album, job.chapter, Ok(())).await?;
        let status: String = store
            .call(|db| db.query_row("SELECT status FROM downloads", [], |row| row.get(0)))
            .await?;
        assert_eq!(status, "paused");
        Ok(())
    }

    #[tokio::test]
    async fn reordering_only_changes_unclaimed_jobs() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("library.db")).await?;
        store
            .call(|db| {
                db.execute_batch(
                    "INSERT INTO downloads(album,title,chapter,label,position) VALUES
                 (1,'测试',2,'第一话',0), (1,'测试',3,'第二话',1), (1,'测试',4,'第三话',2);",
                )
            })
            .await?;
        let first = claim_job(&store).await?.expect("应能领取第一话");
        move_job(&store, 1, first.chapter, false).await?;
        move_job(&store, 1, 4, true).await?;
        let second = claim_job(&store).await?.expect("应能领取重排后的第三话");
        assert_eq!([first.chapter, second.chapter], [2, 4]);
        Ok(())
    }

    #[tokio::test]
    async fn resume_after_restart_fetches_only_missing_pages() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let db = dir.path().join("library.db");
        let store = Store::open(&db).await?;
        let manifest = r#"[100,["10.png","2.png"]]"#;
        store
            .call(move |db| {
                db.execute(
            "INSERT INTO downloads(album,title,chapter,label,position,manifest,total,done,status)
             VALUES(1,'测试',2,'第一话',0,?,2,1,'running')", [manifest]
        )
            })
            .await?;
        let folder = chapter_dir(dir.path(), 1, 2);
        std::fs::create_dir_all(&folder)?;
        let mut first = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(10, 20).write_to(&mut first, image::ImageFormat::Png)?;
        media::write_atomic(&folder.join("0"), first.get_ref()).await?;
        std::fs::write(folder.join("1.0.part"), b"incomplete")?;
        drop(store);
        let store = Store::open(&db).await?;
        let status: String = store
            .call(|db| db.query_row("SELECT status FROM downloads", [], |r| r.get(0)))
            .await?;
        assert_eq!(status, "paused");
        store
            .call(|db| db.execute("UPDATE downloads SET status='queued'", []))
            .await?;
        let job = claim_job(&store).await?.expect("应能领取重试下载");
        let mut second = std::io::Cursor::new(Vec::new());
        image::RgbImage::new(20, 10).write_to(&mut second, image::ImageFormat::Png)?;
        let server = TcpListener::bind("127.0.0.1:0")?;
        let api = JmService::new()?;
        api.set_image_host(&format!("http://{}", server.local_addr()?));
        let response = second.into_inner();
        let thread = std::thread::spawn(move || -> std::io::Result<String> {
            let (mut stream, _) = server.accept()?;
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line)?;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                response.len()
            )?;
            stream.write_all(&response)?;
            Ok(line)
        });
        fetch_chapter(
            dir.path(),
            &store,
            &api,
            &RwLock::new(()),
            &Notify::new(),
            job,
        )
        .await?;
        assert!(thread.join().unwrap()?.contains("/media/photos/2/2.png"));
        assert_eq!(std::fs::read(folder.join("0"))?, first.into_inner());
        let done: u32 = store
            .call(|db| db.query_row("SELECT done FROM downloads", [], |r| r.get(0)))
            .await?;
        assert_eq!(done, 2);
        let mut out = std::io::Cursor::new(Vec::new());
        pdf::write_book(&mut out, &[folder.join("0"), folder.join("1")])?;
        let text = String::from_utf8_lossy(out.get_ref());
        assert!(text.contains("/Count 2"));
        assert!(
            text.find("/MediaBox [0 0 10.0000 20.0000]").unwrap()
                < text.find("/MediaBox [0 0 20.0000 10.0000]").unwrap()
        );
        Ok(())
    }
}
