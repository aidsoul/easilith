use super::io::{self, PixelBuffer, PixelSurface};
use super::CapturedFrame;
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc,
};
use std::thread;
use std::time::Duration;
use windows::Foundation::{AsyncOperationCompletedHandler, AsyncStatus};
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::{OcrEngine, OcrResult};
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

const OCR_TIMEOUT_SECS: u64 = 15;

struct RoGuard(bool);
impl Drop for RoGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe {
                RoUninitialize();
            }
        }
    }
}

/// Runs native Windows 10/11 WinRT OCR (`Windows.Media.Ocr.OcrEngine`) on a top-down BGRA32 buffer.
/// Executes WinRT inside a short-lived dedicated MTA worker thread so calling from Win32 GUI/STA
/// threads never triggers COM apartment conflicts (`RPC_E_CHANGED_MODE`) or modal deadlocks.
pub(crate) fn recognize_bgra_text(width: u32, height: u32, bgra: &[u8]) -> Result<String, String> {
    if width == 0 || height == 0 {
        return Err("Пустая область для распознавания текста.".into());
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(4))
        .ok_or_else(|| "Слишком большой размер изображения для OCR.".to_string())?;
    if bgra.len() < expected {
        return Err("Некорректный буфер изображения для OCR.".into());
    }
    recognize_bgra_owned(width, height, bgra[..expected].to_vec())
}

fn recognize_bgra_owned(width: u32, height: u32, bgra: Vec<u8>) -> Result<String, String> {
    let handle = thread::Builder::new()
        .name("easilith-ocr".into())
        .spawn(move || recognize_bgra_on_mta_thread(width, height, bgra))
        .map_err(|_| "Не удалось запустить поток распознавания текста.".to_string())?;
    match handle.join() {
        Ok(res) => res,
        Err(_) => Err("Внутренняя ошибка потока распознавания текста.".into()),
    }
}

fn recognize_bgra_on_mta_thread(
    width: u32,
    height: u32,
    mut bgra: Vec<u8>,
) -> Result<String, String> {
    let hr_ro = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
    let _ro_guard = RoGuard(hr_ro.is_ok());

    let engine = create_ocr_engine()?;
    let max_dim = OcrEngine::MaxImageDimension().unwrap_or(2600).max(512);

    // Clamp oversized captures proportionally to `OcrEngine::MaxImageDimension` so 4K/ultrawide
    // frames never fail inside WinRT OCR.
    let (ocr_w, ocr_h, src_bytes): (u32, u32, Vec<u8>) = if width > max_dim || height > max_dim {
        let scale = (max_dim as f32 / width as f32).min(max_dim as f32 / height as f32);
        let nw = ((width as f32 * scale).floor() as u32).clamp(1, max_dim);
        let nh = ((height as f32 * scale).floor() as u32).clamp(1, max_dim);
        let surface = PixelSurface {
            width,
            height,
            pixels: PixelBuffer::Bgra32(bgra),
        };
        let resized = surface
            .resize_bilinear(nw, nh)
            .ok_or_else(|| "Не удалось подготовить изображение для OCR.".to_string())?;
        let mut v = match resized.pixels {
            PixelBuffer::Bgra32(v) => v,
            PixelBuffer::Bgr24(_) => unreachable!(),
        };
        for px in v.chunks_exact_mut(4) {
            px[3] = 255;
        }
        (resized.width, resized.height, v)
    } else {
        // Ensure opaque alpha (Bgra8 default alpha mode in SoftwareBitmap::CreateCopyFromBuffer).
        for px in bgra.chunks_exact_mut(4) {
            px[3] = 255;
        }
        (width, height, bgra)
    };

    let writer = DataWriter::new().map_err(|e| format!("Ошибка WinRT DataWriter: {}", e))?;
    writer
        .WriteBytes(&src_bytes)
        .map_err(|e| format!("Ошибка записи буфера OCR: {}", e))?;
    drop(src_bytes);
    let buffer = writer
        .DetachBuffer()
        .map_err(|e| format!("Ошибка подготовки буфера OCR: {}", e))?;

    let bitmap = SoftwareBitmap::CreateCopyFromBuffer(
        &buffer,
        BitmapPixelFormat::Bgra8,
        ocr_w as i32,
        ocr_h as i32,
    )
    .map_err(|e| format!("Не удалось создать SoftwareBitmap для OCR: {}", e))?;

    let op = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("Ошибка запуска Windows OCR: {}", e))?;

    let (tx, rx) = mpsc::sync_channel::<()>(1);
    let signaled = Arc::new(AtomicBool::new(false));
    let signaled_cb = Arc::clone(&signaled);

    let handler = AsyncOperationCompletedHandler::<OcrResult>::new(move |_info, _status| {
        if !signaled_cb.swap(true, Ordering::AcqRel) {
            let _ = tx.try_send(());
        }
        Ok(())
    });
    op.SetCompleted(&handler)
        .map_err(|e| format!("Ошибка ожидания результата OCR: {}", e))?;

    if op.Status().ok() == Some(AsyncStatus::Started) {
        if rx.recv_timeout(Duration::from_secs(OCR_TIMEOUT_SECS)).is_err() {
            let _ = op.Cancel();
            return Err("Превышено время ожидания распознавания текста.".into());
        }
    }

    let result = op
        .GetResults()
        .map_err(|e| format!("Не удалось получить результат OCR: {}", e))?;

    let mut lines_out = Vec::new();
    if let Ok(lines) = result.Lines() {
        let count = lines.Size().unwrap_or(0);
        for i in 0..count {
            if let Ok(line) = lines.GetAt(i) {
                if let Ok(hstr) = line.Text() {
                    let s = hstr.to_string_lossy();
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        lines_out.push(trimmed.to_string());
                    }
                }
            }
        }
    }

    let joined = if lines_out.is_empty() {
        result
            .Text()
            .map(|t| t.to_string_lossy().trim().to_string())
            .unwrap_or_default()
    } else {
        lines_out.join("\r\n")
    };

    drop(result);
    drop(op);
    drop(bitmap);
    drop(buffer);
    drop(writer);
    drop(engine);

    Ok(joined)
}

fn create_ocr_engine() -> Result<OcrEngine, String> {
    if let Ok(engine) = OcrEngine::TryCreateFromUserProfileLanguages() {
        return Ok(engine);
    }
    if let Ok(langs) = OcrEngine::AvailableRecognizerLanguages() {
        let count = langs.Size().unwrap_or(0);
        for i in 0..count {
            if let Ok(lang) = langs.GetAt(i) {
                if let Ok(engine) = OcrEngine::TryCreateFromLanguage(&lang) {
                    return Ok(engine);
                }
            }
        }
    }
    Err("В Windows не установлены языковые пакеты OCR (Параметры → Время и язык → Язык).".into())
}

/// Recognizes text from a `PixelSurface` (`Bgr24` or `Bgra32`).
pub(crate) fn recognize_surface_text(surface: &PixelSurface) -> Result<String, String> {
    if !surface.is_valid() {
        return Err("Некорректное изображение для OCR.".into());
    }
    match &surface.pixels {
        PixelBuffer::Bgra32(v) => recognize_bgra_text(surface.width, surface.height, v),
        PixelBuffer::Bgr24(v) => {
            let px_count = (surface.width as usize).saturating_mul(surface.height as usize);
            let mut bgra = Vec::with_capacity(px_count.saturating_mul(4));
            for px in v.chunks_exact(3).take(px_count) {
                bgra.push(px[0]);
                bgra.push(px[1]);
                bgra.push(px[2]);
                bgra.push(255);
            }
            recognize_bgra_owned(surface.width, surface.height, bgra)
        }
    }
}

/// Recognizes text from `frame` and copies non-empty text into the Windows clipboard.
/// Returns `Ok(char_count)` (`0` when no text was detected).
pub(crate) fn recognize_frame_to_clipboard(frame: &CapturedFrame) -> Result<usize, String> {
    let text = recognize_bgra_text(frame.width, frame.height, &frame.bgra)?;
    if text.trim().is_empty() {
        return Ok(0);
    }
    if !io::copy_text_to_clipboard(&text) {
        return Err("Текст распознан, но не удалось записать его в буфер обмена.".into());
    }
    Ok(text.chars().count())
}

/// Loads an image file on demand, runs native Windows OCR, and copies recognized text to clipboard.
/// Returns `Ok(char_count)` (`0` when no text was detected).
pub(crate) fn recognize_file_to_clipboard(path: &Path) -> Result<usize, String> {
    let surface = io::load_editor_surface(path)
        .ok_or_else(|| "Не удалось открыть файл скриншота для распознавания текста.".to_string())?;
    let text = recognize_surface_text(&surface)?;
    drop(surface);
    if text.trim().is_empty() {
        return Ok(0);
    }
    if !io::copy_text_to_clipboard(&text) {
        return Err("Текст распознан, но не удалось записать его в буфер обмена.".into());
    }
    Ok(text.chars().count())
}
