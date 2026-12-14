use std::{
    ffi::OsStr,
    fs::{self, File, Metadata, OpenOptions},
    io::{Error, ErrorKind, Result},
    os::windows::{
        ffi::OsStrExt,
        fs::FileExt,
        io::{AsRawHandle, BorrowedHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
};

use windows_sys::{
    Win32::{
        Foundation::{HANDLE, INVALID_HANDLE_VALUE, LocalFree},
        Security::Cryptography::{
            BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom, CRYPT_INTEGER_BLOB,
            CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
        },
        Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives},
        System::{
            Com::CoTaskMemFree,
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
                TH32CS_SNAPPROCESS,
            },
            JobObjects::{
                AssignProcessToJobObject, CreateJobObjectW, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
                JobObjectBasicAccountingInformation, QueryInformationJobObject,
            },
            Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
            },
        },
        UI::{
            Shell::{
                FOLDERID_Documents, FOLDERID_LocalAppData, FOLDERID_SavedGames,
                SHGetKnownFolderPath, ShellExecuteW,
            },
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::GUID,
};

use crate::i18n::{tr, translate};

/// Texto no formato da API do Windows, com o zero no fim.
pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

fn check(ok: i32) -> Result<()> {
    if ok == 0 {
        Err(Error::last_os_error())
    } else {
        Ok(())
    }
}

pub fn read_exact_at(file: &File, mut data: &mut [u8], mut offset: u64) -> Result<()> {
    while !data.is_empty() {
        match file.seek_read(data, offset)? {
            0 => return Err(ErrorKind::UnexpectedEof.into()),
            count => {
                data = &mut data[count..];
                offset += count as u64;
            }
        }
    }
    Ok(())
}

pub fn write_all_at(file: &File, mut data: &[u8], mut offset: u64) -> Result<()> {
    while !data.is_empty() {
        match file.seek_write(data, offset)? {
            0 => return Err(ErrorKind::WriteZero.into()),
            count => {
                data = &data[count..];
                offset += count as u64;
            }
        }
    }
    Ok(())
}

/// Bytes livres no disco de `dir`.
pub fn free_space(dir: &Path) -> Result<u64> {
    let dir = wide(dir);
    let mut free = 0;
    // SAFETY: `dir` termina em zero e `free` vive durante a chamada.
    check(unsafe { GetDiskFreeSpaceExW(dir.as_ptr(), &mut free, null_mut(), null_mut()) })?;
    Ok(free)
}

/// Aqui o espaço é reservado assim que o tamanho do arquivo é definido.
pub fn allocated(data: &Metadata) -> u64 {
    data.len()
}

/// Gravar o disco inteiro exige administrador; quem garante é `flush_file`.
pub fn flush_disk(_: &Path) -> Result<()> {
    Ok(())
}

/// Garante no disco o que foi gravado neste arquivo.
pub fn flush_file(path: &Path) -> Result<()> {
    OpenOptions::new().write(true).open(path)?.sync_all()
}

pub fn make_executable(_: &Path) -> Result<()> {
    Ok(())
}

/// Dentro da pasta do usuário, o Windows já não deixa os outros entrarem.
pub fn private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir)
}

pub fn private_file(_: &Path) -> Result<()> {
    Ok(())
}

pub fn private_options() -> OpenOptions {
    OpenOptions::new()
}

/// Cifra com a chave que o Windows guarda para este usuário: copiado para outro
/// computador ou lido por outra pessoa, o arquivo não serve.
pub fn seal(secret: Vec<u8>) -> Result<Vec<u8>> {
    protect(secret, |input, output| {
        // SAFETY: os dois blocos são válidos durante a chamada.
        unsafe {
            CryptProtectData(
                input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                output,
            )
        }
    })
}

pub fn unseal(sealed: Vec<u8>) -> Result<Vec<u8>> {
    protect(sealed, |input, output| {
        // SAFETY: os dois blocos são válidos durante a chamada.
        unsafe {
            CryptUnprotectData(
                input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                output,
            )
        }
    })
}

fn protect(
    mut data: Vec<u8>,
    call: impl Fn(*const CRYPT_INTEGER_BLOB, *mut CRYPT_INTEGER_BLOB) -> i32,
) -> Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len()).map_err(Error::other)?,
        pbData: data.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    check(call(&input, &mut output))?;
    // SAFETY: a chamada deu certo, então `output` descreve um bloco dela, que é
    // copiado e devolvido.
    unsafe {
        let bytes = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(bytes)
    }
}

pub fn random(bytes: &mut [u8]) -> Result<()> {
    let size = u32::try_from(bytes.len()).map_err(Error::other)?;
    // SAFETY: escreve exatamente `size` bytes em `bytes`.
    let status = unsafe {
        BCryptGenRandom(
            null_mut(),
            bytes.as_mut_ptr(),
            size,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status < 0 {
        return Err(Error::other(translate(
            "o Windows não gerou números aleatórios",
        )));
    }
    Ok(())
}

/// Discos internos e removíveis, como `C:\`.
pub fn disks() -> Result<Vec<PathBuf>> {
    const REMOVABLE: u32 = 2;
    const FIXED: u32 = 3;
    // SAFETY: não recebe nada.
    let mask = unsafe { GetLogicalDrives() };
    Ok(('A'..='Z')
        .enumerate()
        .filter(|(index, _)| mask & (1 << index) != 0)
        .map(|(_, letter)| format!("{letter}:\\"))
        .filter(|root| {
            let root = wide(root);
            // SAFETY: `root` termina em zero.
            [REMOVABLE, FIXED].contains(&unsafe { GetDriveTypeW(root.as_ptr()) })
        })
        .map(PathBuf::from)
        .collect())
}

/// Abre uma pasta ou um endereço no programa padrão.
pub fn open(target: &Path) -> Result<()> {
    let (verb, target) = (wide("open"), wide(target));
    // SAFETY: os textos terminam em zero.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    // Por tradição, só acima de 32 deu certo.
    if result as isize > 32 {
        Ok(())
    } else {
        Err(Error::last_os_error())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum UserFolder {
    LocalAppData,
    Documents,
    SavedGames,
}

/// A pasta de verdade: a pessoa pode ter mudado Documentos de disco, por exemplo.
pub fn user_folder(folder: UserFolder) -> Result<PathBuf> {
    let id: GUID = match folder {
        UserFolder::LocalAppData => FOLDERID_LocalAppData,
        UserFolder::Documents => FOLDERID_Documents,
        UserFolder::SavedGames => FOLDERID_SavedGames,
    };
    let mut text = null_mut();
    // SAFETY: em caso de sucesso `text` é um texto com zero no fim; nos dois casos
    // ele precisa ser devolvido.
    unsafe {
        let result = SHGetKnownFolderPath(&id, 0, null_mut(), &mut text);
        let path = (result >= 0 && !text.is_null()).then(|| {
            let size = (0..).take_while(|&index| *text.add(index) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(text, size))
        });
        CoTaskMemFree(text.cast());
        path.map(PathBuf::from)
            .ok_or_else(|| Error::other(tr!("o Windows não informou a pasta {folder:?}")))
    }
}

/// Algum programa desta pasta está aberto?
pub fn is_running_in(dir: &Path) -> bool {
    let plain = |path: &Path| {
        let text = path.to_string_lossy().to_lowercase();
        PathBuf::from(text.strip_prefix(r"\\?\").unwrap_or(&text))
    };
    let dirs = [
        Some(plain(dir)),
        dir.canonicalize().ok().map(|dir| plain(&dir)),
    ];
    processes().unwrap_or_default().iter().any(|program| {
        let program = plain(program);
        dirs.iter().flatten().any(|dir| program.starts_with(dir))
    })
}

/// Programas abertos que este usuário pode ver.
fn processes() -> Result<Vec<PathBuf>> {
    // SAFETY: o resultado é conferido antes de ter um dono.
    let snapshot = unsafe {
        match CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            INVALID_HANDLE_VALUE => return Err(Error::last_os_error()),
            handle => OwnedHandle::from_raw_handle(handle),
        }
    };
    // SAFETY: é uma estrutura só de números.
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
    let mut found = Vec::new();
    // SAFETY: `entry` informa o próprio tamanho.
    let mut more = unsafe { Process32FirstW(snapshot.as_raw_handle(), &mut entry) };
    while more != 0 {
        found.extend(program(entry.th32ProcessID));
        // SAFETY: como acima.
        more = unsafe { Process32NextW(snapshot.as_raw_handle(), &mut entry) };
    }
    Ok(found)
}

fn program(id: u32) -> Option<PathBuf> {
    // SAFETY: o resultado é conferido antes de ter um dono.
    let process = unsafe {
        let handle: HANDLE = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
        (!handle.is_null()).then(|| OwnedHandle::from_raw_handle(handle))?
    };
    let mut text = vec![0; 32768];
    let mut size = text.len() as u32;
    // SAFETY: `size` é o tamanho de `text`, e volta com o que foi escrito.
    let ok = unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, text.as_mut_ptr(), &mut size)
    };
    (ok != 0).then(|| String::from_utf16_lossy(&text[..size as usize]).into())
}

/// Um programa e todos os que ele abrir. Fechar isto não encerra nenhum deles.
pub struct Family(OwnedHandle);

impl Family {
    pub fn of(process: BorrowedHandle<'_>) -> Result<Self> {
        // SAFETY: o resultado é conferido antes de ter um dono.
        let job = unsafe {
            let handle = CreateJobObjectW(null(), null());
            if handle.is_null() {
                return Err(Error::last_os_error());
            }
            OwnedHandle::from_raw_handle(handle)
        };
        // SAFETY: os dois são válidos.
        check(unsafe { AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) })?;
        Ok(Self(job))
    }

    pub fn is_open(&self) -> bool {
        // SAFETY: é uma estrutura só de números, e o tamanho informado é o dela.
        unsafe {
            let mut info: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = std::mem::zeroed();
            let ok = QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut info).cast(),
                size_of_val(&info) as u32,
                null_mut(),
            );
            ok != 0 && info.ActiveProcesses > 0
        }
    }
}
