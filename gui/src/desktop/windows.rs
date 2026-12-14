//! A bandeja e as notificações saem do mesmo ícone, cuidado por uma thread com uma
//! janela invisível, que é como o Windows entrega os cliques.

use std::{
    collections::VecDeque,
    path::Path,
    ptr::{null, null_mut},
    sync::{Mutex, OnceLock, PoisonError, mpsc},
};

use anyhow::{Context, Result, ensure};
use epic_rs::i18n::{tr, translate};
use epic_rs::sys::wide;
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
    Graphics::Gdi::{CreateBitmap, DeleteObject},
    System::{
        LibraryLoader::GetModuleHandleW,
        Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
            RegSetKeyValueW,
        },
    },
    UI::{
        Shell::{
            NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_LARGE_ICON, NIIF_USER, NIM_ADD,
            NIM_MODIFY, NOTIFYICONDATAW, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
            DestroyIcon, DestroyMenu, DispatchMessageW, GetCursorPos, GetMessageW, HICON, ICONINFO,
            IDI_APPLICATION, LoadIconW, MF_STRING, MSG, PostMessageW, RegisterClassW,
            RegisterWindowMessageW, SetForegroundWindow, TPM_NONOTIFY, TPM_RETURNCMD,
            TrackPopupMenu, WM_APP, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW,
        },
    },
};

use super::Action;

/// Cliques no ícone.
const CLICKED: u32 = WM_APP + 1;
/// Há notificações na fila.
const NOTICE: u32 = WM_APP + 2;
const OPEN: i32 = 1;
const QUIT: i32 = 2;

struct Notice {
    title: String,
    text: String,
    /// Lado do quadrado e os pixels em BGRA.
    image: Option<(i32, Vec<u8>)>,
}

struct Tray {
    window: usize,
    open: Action,
    quit: Action,
    notices: Mutex<VecDeque<Notice>>,
    /// O Explorer avisa com esta mensagem quando recomeça, e aí os ícones somem.
    restarted: u32,
}

static TRAY: OnceLock<Tray> = OnceLock::new();

/// Fica na bandeja enquanto o programa estiver aberto. Falha se o ambiente não
/// tiver uma.
pub async fn tray(open: Action, quit: Action) -> Result<()> {
    if TRAY.get().is_some() {
        return Ok(());
    }
    let (ready, result) = mpsc::channel();
    std::thread::spawn(move || {
        let window = create_window();
        let created = !window.is_null() && add_icon(window);
        if created {
            // SAFETY: o texto termina em zero.
            let restarted = unsafe { RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()) };
            let _ = TRAY.set(Tray {
                window: window as usize,
                open,
                quit,
                notices: Mutex::default(),
                restarted,
            });
        }
        let _ = ready.send(created);
        if !created {
            return;
        }
        // SAFETY: laço comum de mensagens; `message` é preenchida antes de usada.
        unsafe {
            let mut message: MSG = std::mem::zeroed();
            while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                DispatchMessageW(&message);
            }
        }
    });
    let created = tokio::task::spawn_blocking(move || result.recv()).await??;
    ensure!(created, tr!("não há uma bandeja neste ambiente"));
    Ok(())
}

/// O menu é montado a cada clique, já no idioma atual.
pub fn refresh_tray() {}

/// `image` é um arquivo, mostrado no lugar do ícone do programa.
pub async fn notify(title: &str, text: &str, image: Option<&Path>) -> Result<()> {
    let tray = TRAY
        .get()
        .context(tr!("sem a bandeja não há como mostrar notificações"))?;
    let mut notices = tray.notices.lock().unwrap_or_else(PoisonError::into_inner);
    notices.push_back(Notice {
        title: title.to_owned(),
        text: text.to_owned(),
        image: image.and_then(read_image),
    });
    drop(notices);
    // SAFETY: a janela dura enquanto o programa durar.
    unsafe { PostMessageW(tray.window as HWND, NOTICE, 0, 0) };
    Ok(())
}

fn read_image(path: &Path) -> Option<(i32, Vec<u8>)> {
    const SIDE: u32 = 64;
    let image = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?
        .resize_to_fill(SIDE, SIDE, image::imageops::FilterType::Triangle);
    let mut pixels = image.into_rgba8().into_raw();
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some((SIDE as i32, pixels))
}

fn create_window() -> HWND {
    let class = wide("epic-rs-bandeja");
    // SAFETY: os textos terminam em zero e vivem até o fim das chamadas.
    unsafe {
        let module = GetModuleHandleW(null());
        let info = WNDCLASSW {
            lpfnWndProc: Some(on_message),
            hInstance: module,
            lpszClassName: class.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassW(&info);
        // Nunca é mostrada. Não é uma janela "só de mensagens", porque essas não
        // recebem o aviso de que o Explorer recomeçou.
        CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            module,
            null(),
        )
    }
}

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: 1,
        // SAFETY: é uma estrutura só de números.
        ..unsafe { std::mem::zeroed() }
    }
}

fn add_icon(window: HWND) -> bool {
    let mut data = icon_data(window);
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = CLICKED;
    fill(&mut data.szTip, "epic-rs");
    // SAFETY: `data` informa o próprio tamanho; o ícone 1 é o embutido no programa.
    unsafe {
        data.hIcon = LoadIconW(GetModuleHandleW(null()), std::ptr::without_provenance(1));
        if data.hIcon.is_null() {
            data.hIcon = LoadIconW(null_mut(), IDI_APPLICATION);
        }
        Shell_NotifyIconW(NIM_ADD, &data) != 0
    }
}

/// Copia o que couber, sempre com zero no fim.
fn fill<const N: usize>(target: &mut [u16; N], text: &str) {
    let mut size = 0;
    for letter in text.chars() {
        let mut units = [0; 2];
        let units = letter.encode_utf16(&mut units);
        if size + units.len() >= N {
            break;
        }
        target[size..size + units.len()].copy_from_slice(units);
        size += units.len();
    }
    target[size] = 0;
}

fn show(window: HWND, notice: &Notice) {
    let mut data = icon_data(window);
    data.uFlags = NIF_INFO;
    fill(&mut data.szInfoTitle, &notice.title);
    // Com o texto vazio o Windows não mostraria nada.
    let text = if notice.text.is_empty() {
        " "
    } else {
        &notice.text
    };
    fill(&mut data.szInfo, text);
    let icon = notice.image.as_ref().and_then(make_icon);
    if let Some(icon) = icon {
        data.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
        data.hBalloonIcon = icon;
    }
    // SAFETY: `data` informa o próprio tamanho; o ícone é nosso e só é destruído
    // depois de o Windows copiá-lo.
    unsafe {
        Shell_NotifyIconW(NIM_MODIFY, &data);
        if let Some(icon) = icon {
            DestroyIcon(icon);
        }
    }
}

fn make_icon((side, pixels): &(i32, Vec<u8>)) -> Option<HICON> {
    // Um bit por ponto, em linhas de 16 bits: tudo zero é tudo visível.
    let mask = vec![0u8; (side * side / 8) as usize];
    // SAFETY: os dois blocos têm o tamanho que as medidas pedem, e os bitmaps são
    // copiados pelo ícone antes de destruídos.
    unsafe {
        let color = CreateBitmap(*side, *side, 1, 32, pixels.as_ptr().cast());
        let mask = CreateBitmap(*side, *side, 1, 1, mask.as_ptr().cast());
        let icon = CreateIconIndirect(&ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        });
        DeleteObject(color);
        DeleteObject(mask);
        (!icon.is_null()).then_some(icon)
    }
}

unsafe extern "system" fn on_message(
    window: HWND,
    message: u32,
    wide_value: WPARAM,
    value: LPARAM,
) -> LRESULT {
    if let Some(tray) = TRAY.get() {
        match message {
            CLICKED if value as u32 == WM_LBUTTONUP => (tray.open)(),
            CLICKED if value as u32 == WM_RBUTTONUP => match menu(window) {
                OPEN => (tray.open)(),
                QUIT => (tray.quit)(),
                _ => {}
            },
            NOTICE => loop {
                let next = tray
                    .notices
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .pop_front();
                let Some(notice) = next else { break };
                show(window, &notice);
            },
            _ if message == tray.restarted => _ = add_icon(window),
            _ => {}
        }
    }
    // SAFETY: repassa exatamente o que chegou.
    unsafe { DefWindowProcW(window, message, wide_value, value) }
}

fn menu(window: HWND) -> i32 {
    // SAFETY: os textos terminam em zero e o menu é destruído no fim.
    unsafe {
        let menu = CreatePopupMenu();
        AppendMenuW(
            menu,
            MF_STRING,
            OPEN as usize,
            wide(translate("Abrir")).as_ptr(),
        );
        AppendMenuW(
            menu,
            MF_STRING,
            QUIT as usize,
            wide(translate("Sair do epic-rs")).as_ptr(),
        );
        let mut place = POINT { x: 0, y: 0 };
        GetCursorPos(&mut place);
        // Sem isto o menu não fecharia ao clicar fora dele.
        SetForegroundWindow(window);
        let flags = TPM_RETURNCMD | TPM_NONOTIFY;
        let chosen = TrackPopupMenu(menu, flags, place.x, place.y, 0, window, null());
        DestroyMenu(menu);
        chosen
    }
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_NAME: &str = "epic-rs";

pub fn starts_with_session() -> bool {
    let (key, name) = (wide(RUN_KEY), wide(RUN_NAME));
    // SAFETY: só pergunta se o valor existe, sem recebê-lo.
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            null_mut(),
        ) == 0
    }
}

pub fn set_start_with_session(on: bool) -> Result<()> {
    let (key, name) = (wide(RUN_KEY), wide(RUN_NAME));
    if !on {
        if starts_with_session() {
            // SAFETY: os textos terminam em zero.
            let result =
                unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr()) };
            ensure!(result == 0, tr!("o Windows recusou a mudança ({result})"));
        }
        return Ok(());
    }
    let program = std::env::current_exe()?;
    let value = wide(format!("\"{}\" --background", program.display()));
    // SAFETY: os textos terminam em zero e o tamanho, em bytes, é o de `value`.
    let result = unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            REG_SZ,
            value.as_ptr().cast(),
            u32::try_from(value.len() * 2)?,
        )
    };
    ensure!(result == 0, tr!("o Windows recusou a mudança ({result})"));
    Ok(())
}
