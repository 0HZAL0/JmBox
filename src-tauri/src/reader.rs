use std::io::Write;

use tauri::AppHandle;
use tauri_plugin_dialog::DialogExt;
#[cfg(target_os = "android")]
use tauri_plugin_fs::{FsExt, OpenOptions};

use crate::error::{AppError, CmdResult};
use crate::store::ReaderPosition;
use crate::{media, state};

#[tauri::command]
#[specta::specta]
pub async fn reader_progress(app: AppHandle, album_id: u32) -> CmdResult<Option<ReaderPosition>> {
    state(&app).store.reader_position(album_id).await
}

#[tauri::command]
#[specta::specta]
pub async fn reader_save_progress(
    app: AppHandle,
    album_id: u32,
    chapter_id: u32,
    page: u32,
) -> CmdResult<()> {
    state(&app)
        .store
        .save_reader_position(album_id, chapter_id, page)
        .await
}

#[tauri::command]
#[specta::specta]
pub async fn reader_bookmarks(app: AppHandle, album_id: u32) -> CmdResult<Vec<ReaderPosition>> {
    state(&app).store.reader_bookmarks(album_id).await
}

#[tauri::command]
#[specta::specta]
pub async fn reader_set_bookmark(
    app: AppHandle,
    album_id: u32,
    chapter_id: u32,
    page: u32,
    bookmarked: bool,
) -> CmdResult<()> {
    state(&app)
        .store
        .set_reader_bookmark(album_id, chapter_id, page, bookmarked)
        .await
}

#[tauri::command]
#[specta::specta]
pub async fn reader_save_page(
    app: AppHandle,
    album_id: u32,
    chapter_id: u32,
    page: u32,
    offline: bool,
) -> CmdResult<bool> {
    let bytes = if offline {
        media::read_downloaded_page(&app, album_id, chapter_id, page).await?
    } else {
        let chapter = state(&app).api.chapter(chapter_id).await?;
        let name = chapter
            .images
            .get(page as usize)
            .ok_or_else(|| AppError::image("页码超出范围"))?;
        media::read_online_page(&app, chapter.scramble_id, chapter_id, name).await?
    };
    let kind = infer::get(&bytes)
        .filter(|kind| kind.mime_type().starts_with("image/"))
        .ok_or_else(|| AppError::image("无法识别要保存的图片格式"))?;
    let extension = kind.extension();

    tokio::task::spawn_blocking(move || -> anyhow::Result<bool> {
        let name = format!(
            "JM{album_id}-{chapter_id}-{}.{}",
            u64::from(page) + 1,
            extension
        );
        let Some(target) = app
            .dialog()
            .file()
            .add_filter("图片", &[extension])
            .set_file_name(name)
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
            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            file.write_all(&bytes)?;
            file.as_file().sync_all()?;
            file.persist(path)?;
        }
        #[cfg(target_os = "android")]
        {
            let mut options = OpenOptions::new();
            options.write(true).create(true).truncate(true);
            let mut file = app.fs().open(target, options)?;
            file.write_all(&bytes)?;
            file.flush()?;
        }
        Ok(true)
    })
    .await
    .map_err(|error| AppError::internal(error.to_string()))?
    .map_err(AppError::from)
}
