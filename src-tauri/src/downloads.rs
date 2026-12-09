use std::collections::HashSet;
#[cfg(target_os = "android")]
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;
#[cfg(target_os = "android")]
use tauri_plugin_fs::{FsExt, OpenOptions};
use tokio_rusqlite::rusqlite::{OptionalExtension, params};

use crate::error::{AppError, CmdResult};
use crate::{data_dir, media, pdf, state};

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
    state(&app).store.call(|db| {
        db.prepare("SELECT album,title,chapter,label,position,status,done,total,error FROM downloads ORDER BY album,position,chapter")?
            .query_map([], |r| Ok(Download {
                album:r.get(0)?, title:r.get(1)?, chapter:r.get(2)?, label:r.get(3)?, position:r.get(4)?,
                status:r.get(5)?, done:r.get(6)?, total:r.get(7)?, error:r.get(8)?,
            }))?.collect()
    }).await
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
            tx.execute("INSERT INTO downloads(album,title,chapter,label,position) VALUES (?1,?2,?3,?4,?5)
                ON CONFLICT(album,chapter) DO UPDATE SET status='queued',error=NULL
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

async fn run_queue(app: &AppHandle) -> CmdResult<()> {
    let shared = state(app);
    let _worker = shared.download_queue.lock().await;
    loop {
        let job = shared.store.call(|db| db.query_row(
            "SELECT album,chapter,manifest FROM downloads WHERE status='queued' ORDER BY rowid LIMIT 1",
            [], |r| Ok((r.get::<_,u32>(0)?, r.get::<_,u32>(1)?, r.get::<_,Option<String>>(2)?))
        ).optional()).await?;
        let Some((album, chapter, manifest)) = job else {
            return Ok(());
        };
        shared
            .store
            .call(move |db| {
                db.execute(
                    "UPDATE downloads SET status='running' WHERE album=? AND chapter=?",
                    [album, chapter],
                )
            })
            .await?;
        let error = fetch_chapter(
            &data_dir(app)?,
            &shared.store,
            &shared.api,
            album,
            chapter,
            manifest,
        )
        .await
        .err()
        .map(|e| e.to_string());
        let status = if error.is_some() { "failed" } else { "ready" };
        shared
            .store
            .call(move |db| {
                db.execute(
                    "UPDATE downloads SET status=?, error=? WHERE album=? AND chapter=?",
                    params![status, error, album, chapter],
                )
            })
            .await?;
    }
}

async fn fetch_chapter(
    root: &Path,
    store: &crate::store::Store,
    api: &crate::api::JmService,
    album: u32,
    id: u32,
    manifest: Option<String>,
) -> CmdResult<()> {
    let directory = chapter_dir(root, album, id);
    let (scramble, names): (u32, Vec<String>) = if let Some(json) = manifest {
        serde_json::from_str(&json).map_err(|e| AppError::db(e.to_string()))?
    } else {
        let chapter = api.chapter(id).await?;
        if chapter.images.is_empty() {
            return Err(AppError::image("本章没有图片"));
        }
        let total =
            u32::try_from(chapter.images.len()).map_err(|_| AppError::image("章节页数过多"))?;
        let json = serde_json::to_string(&(chapter.scramble_id, &chapter.images))
            .map_err(|e| AppError::db(e.to_string()))?;
        store
            .call(move |db| {
                db.execute(
                    "UPDATE downloads SET manifest=?,total=? WHERE album=? AND chapter=?",
                    params![json, total, album, id],
                )
            })
            .await?;
        (chapter.scramble_id, chapter.images)
    };
    for (index, name) in names.iter().enumerate() {
        let path = directory.join(index.to_string());
        if !path.is_file() {
            let bytes = api.photo(scramble, id, name).await?;
            let bytes = tokio::task::spawn_blocking(move || {
                image::load_from_memory(&bytes).map_err(|e| AppError::image(e.to_string()))?;
                Ok::<_, AppError>(bytes)
            })
            .await
            .map_err(|e| AppError::internal(e.to_string()))??;
            media::write_atomic(&path, &bytes).await?;
        }
        store
            .call(move |db| {
                db.execute(
                    "UPDATE downloads SET done=? WHERE album=? AND chapter=?",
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
    use crate::{api::JmService, store::Store};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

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
        fetch_chapter(dir.path(), &store, &api, 1, 2, Some(manifest.into())).await?;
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
