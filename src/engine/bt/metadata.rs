//! Treat remote metainfo as untrusted even when fetched via a magnet link.
use crate::model::validate_filename;
use crate::storage::output::{self, Stamp};
use anyhow::{Context, Result, ensure};
use librqbit::{Magnet, sanitize_component, torrent_from_bytes};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    fs::{self, File},
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
};

pub(super) const MAX_META: u64 = 10 * 1024 * 1024;

pub(super) struct Metadata {
    pub hash: String,
    pub name: String,
    pub restrict_trackers: bool,
    single: bool,
    paths: Vec<Entry>,
}

struct Entry {
    path: PathBuf,
    len: u64,
    padding: bool,
}

#[derive(Default)]
pub(super) struct Existing {
    pub allocated: u64,
    pub length: u64,
    pub missing: bool,
}

// rqbit can decode, truncate or substitute file names for the local disk.
// Admission and resume require the original UTF-8 name, byte for byte.
fn component(bytes: &[u8]) -> Result<&str> {
    let name = std::str::from_utf8(bytes).context("种子文件名不是有效的 UTF-8")?;
    validate_filename(name)?;
    ensure!(
        sanitize_component(Cow::Borrowed(name)) == name,
        "种子文件名无法原样保存"
    );
    Ok(name)
}

/// Limit BEP 53 input before librqbit's parser expands inclusive ranges.
/// Never turn an invalid or empty selection into a full download.
pub(crate) fn magnet_selection(url: &url::Url) -> Result<Option<Vec<usize>>> {
    const MAX_SELECTED: usize = 4096;
    fn parse(index: &str) -> Result<usize> {
        ensure!(
            !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()),
            "磁力链接文件编号无效"
        );
        let index = index.parse::<usize>().context("磁力链接文件编号过大")?;
        ensure!(index <= 65535, "磁力链接文件编号过大");
        Ok(index)
    }
    let mut requested = None;
    for (key, value) in url
        .query_pairs()
        .filter(|(key, _)| key.eq_ignore_ascii_case("so"))
    {
        ensure!(
            key == "so" && requested.is_none(),
            "磁力链接的 so 参数无效或重复"
        );
        let mut files = Vec::new();
        for part in value.split(',') {
            let (first, last) = part.split_once('-').unwrap_or((part, part));
            let (first, last) = (parse(first)?, parse(last)?);
            ensure!(
                first <= last && last - first < MAX_SELECTED - files.len(),
                "磁力链接文件范围无效或超过 4096 项"
            );
            files.extend(first..=last);
        }
        files.sort_unstable();
        ensure!(
            files.windows(2).all(|p| p[0] != p[1]),
            "磁力链接文件编号重复"
        );
        requested = Some(files);
    }
    Ok(requested)
}

/// Save the confirmed wire indices in BEP 53 form. Keep existing parameters
/// byte-for-byte, including tracker escapes. Never append a second selection.
pub(crate) fn selected_source(source: &str, indices: &[usize]) -> Result<String> {
    source_with_selection(source, Some(indices))
}

pub(crate) fn source_with_selection(source: &str, selection: Option<&[usize]>) -> Result<String> {
    let (hash, _, current) = magnet(source)?;
    if current.as_deref() == selection {
        return Ok(source.to_owned());
    }
    let indices = selection.unwrap_or_default();
    ensure!(
        selection.is_none()
            || (!indices.is_empty()
                && indices.len() <= 4096
                && indices.last().is_some_and(|n| *n <= 65535)
                && indices.windows(2).all(|w| w[0] < w[1])),
        "请选择 1 到 4096 个有效的种子文件"
    );
    let (base, fragment) = source.split_at(source.find('#').unwrap_or(source.len()));
    let raw = base.strip_prefix("magnet:?").context("磁力链接无效")?;
    let fields = raw
        .split('&')
        .filter(|field| {
            !url::form_urlencoded::parse(field.as_bytes()).any(|(name, _)| name == "so")
        })
        .collect::<Vec<_>>()
        .join("&");
    let mut ranges = Vec::new();
    let mut rest = indices;
    while let Some((&first, tail)) = rest.split_first() {
        let mut last = first;
        rest = tail;
        while let Some((&next, tail)) = rest.split_first()
            && next == last + 1
        {
            last = next;
            rest = tail;
        }
        ranges.push(if first == last {
            first.to_string()
        } else {
            format!("{first}-{last}")
        });
    }
    let selected = if selection.is_some() {
        format!("magnet:?{fields}&so={}{fragment}", ranges.join(","))
    } else {
        format!("magnet:?{fields}{fragment}")
    };
    let (identity, _, parsed) = magnet(&selected)?;
    ensure!(
        identity == hash && parsed.as_deref() == selection,
        "磁力文件选择无效"
    );
    Ok(selected)
}

pub(super) fn magnet(source: &str) -> Result<(String, String, Option<Vec<usize>>)> {
    let url = url::Url::parse(source)?;
    let files = magnet_selection(&url)?;
    for (_, value) in url.query_pairs().filter(|(key, _)| key == "tr") {
        if let Ok(tracker) = url::Url::parse(&value) {
            check_tracker(&tracker)?;
        }
    }
    let magnet = Magnet::parse(source).context("无法解析磁力链接")?;
    let id = magnet.as_id20().context("暂不支持纯 BitTorrent v2 链接")?;
    let name = magnet
        .name
        .filter(|name| !name.is_empty() && validate_filename(name).is_ok())
        .unwrap_or_else(|| format!("磁力任务 {}", &id.as_string()[..10]));
    Ok((id.as_string(), name, files))
}

fn check_tracker(url: &url::Url) -> Result<()> {
    ensure!(
        url.username().is_empty() && url.password().is_none(),
        "不支持带登录信息的 Tracker 地址"
    );
    Ok(())
}

/// The UI uses these rows directly. Padding entries are implementation
/// details of hybrid torrents and must not shift the user's selection.
pub(crate) fn inspect(path: &Path) -> Result<Vec<(String, u64)>> {
    let metadata = Metadata::parse(&read(path)?)?;
    Ok(metadata
        .selected_entries(None)
        .map(|(path, len)| (path.to_string_lossy().into_owned(), len))
        .collect())
}

pub(super) fn read(path: &Path) -> Result<Vec<u8>> {
    let file = File::open(path).context("无法打开种子文件")?;
    ensure!(file.metadata()?.is_file(), "请选择有效的种子文件");
    let mut bytes = Vec::new();
    file.take(MAX_META + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

impl Metadata {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        ensure!(
            !bytes.is_empty() && bytes.len() <= MAX_META as usize,
            "种子为空或超过 10 MB"
        );
        let meta = torrent_from_bytes(bytes).context("种子格式错误或不支持纯 BitTorrent v2")?;
        // Check even an announce field shadowed by announce-list. An unknown
        // endpoint, passkey or undecodable URL rules out extra public trackers.
        let restrict_trackers = meta.info.data.private
            || meta
                .announce
                .iter()
                .chain(meta.announce_list.iter().flatten())
                .any(|tracker| {
                    let raw = tracker.as_ref();
                    !raw.is_empty()
                        && std::str::from_utf8(raw)
                            .map_or(true, super::super::magnet_sources::sensitive_tracker)
                });
        for tracker in meta.iter_announce() {
            if let Ok(raw) = std::str::from_utf8(tracker.as_ref())
                && let Ok(url) = url::Url::parse(raw)
            {
                check_tracker(&url)?;
            }
        }
        let raw = meta.info.data;
        let name = component(raw.name.context("种子缺少名称")?.0)?;
        // rqbit 9 prefers nonempty .utf-8 aliases. A saved v1 task may
        // already have files under its original name and path.
        ensure!(raw.raw_name() == raw.name.as_ref(), "种子名称不一致");
        if let Some(files) = &raw.files {
            for file in files {
                ensure!(
                    file.path_utf8
                        .as_ref()
                        .is_none_or(|path| path.is_empty() || path == &file.path),
                    "种子文件路径不一致"
                );
            }
        }
        let info = raw.validate().context("种子文件或分片信息无效")?;
        let lengths = info.lengths();
        let count = u64::from(lengths.total_pieces());
        ensure!(
            lengths.total_length() < (1 << 46)
                && count <= MAX_META / 20
                && count * 20 == info.info().pieces.as_ref().len() as u64,
            "种子分片信息无效"
        );
        let mut seen = HashSet::new();
        let mut paths = Vec::new();
        for file in info.iter_file_details() {
            let attrs = file.attrs();
            ensure!(
                !attrs.symlink && file.symlink_path.is_none(),
                "种子含符号链接"
            );
            let mut path = PathBuf::new();
            for part in file.filename.iter_components_bytes() {
                path.push(component(part)?);
            }
            ensure!(
                !path.as_os_str().is_empty() && seen.insert(path.to_string_lossy().to_lowercase()),
                "种子路径为空或重复"
            );
            paths.push(Entry {
                path,
                len: file.len,
                padding: attrs.padding,
            });
        }
        Ok(Self {
            hash: meta.info_hash.as_string(),
            name: name.to_owned(),
            restrict_trackers,
            single: info.info().files.is_none(),
            paths,
        })
    }

    pub(super) fn picker_rows(
        &self,
        initial: Option<&[usize]>,
    ) -> Result<Vec<(usize, String, u64, bool)>> {
        ensure!(self.paths.len() <= 65_536, "种子文件数量过多");
        self.selected_size(initial)?;
        Ok(self
            .paths
            .iter()
            .enumerate()
            .filter(|(_, entry)| !entry.padding)
            .map(|(id, entry)| {
                (
                    id,
                    entry.path.to_string_lossy().into_owned(),
                    entry.len,
                    initial.is_none_or(|ids| ids.binary_search(&id).is_ok()),
                )
            })
            .collect())
    }

    pub(super) fn selected_entries(
        &self,
        files: Option<&[usize]>,
    ) -> impl Iterator<Item = (&Path, u64)> {
        self.paths
            .iter()
            .enumerate()
            .filter_map(move |(index, entry)| {
                (!entry.padding && files.is_none_or(|ids| ids.binary_search(&index).is_ok()))
                    .then_some((entry.path.as_path(), entry.len))
            })
    }

    pub(super) fn size_with_padding(&self) -> u64 {
        self.paths.iter().map(|entry| entry.len).sum()
    }

    pub(super) fn dropped_bytes(&self, before: Option<&[usize]>, after: Option<&[usize]>) -> u64 {
        self.paths
            .iter()
            .enumerate()
            .filter(|(id, entry)| {
                !entry.padding
                    && before.is_none_or(|ids| ids.binary_search(id).is_ok())
                    && after.is_some_and(|ids| ids.binary_search(id).is_err())
            })
            .map(|(_, entry)| entry.len)
            .sum()
    }

    /// Convert UI row numbers to wire indices exactly once at admission.
    pub fn local_selection(&self, selected: Option<Vec<usize>>) -> Result<Option<Vec<usize>>> {
        let Some(mut files) = selected else {
            return Ok(None);
        };
        let indices: Vec<_> = self
            .paths
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| (!entry.padding).then_some(i))
            .collect();
        for id in &mut files {
            *id = *indices.get(*id).context("种子文件编号超出范围")?;
        }
        files.sort_unstable();
        self.selected_size(Some(&files))?;
        Ok(Some(files))
    }

    pub fn selected_size(&self, files: Option<&[usize]>) -> Result<u64> {
        let Some(files) = files else {
            return Ok(self.selected_entries(None).map(|(_, len)| len).sum());
        };
        ensure!(
            !files.is_empty() && files.windows(2).all(|p| p[0] < p[1]),
            "种子文件选择为空、重复或顺序无效"
        );
        let mut total = 0;
        for &index in files {
            let entry = self.paths.get(index).context("种子文件编号超出范围")?;
            ensure!(!entry.padding, "不能选择种子的填充文件");
            total += entry.len;
        }
        ensure!(total > 0, "请至少选择一个非空文件");
        Ok(total)
    }

    pub fn output(&self, folder: &Path) -> PathBuf {
        if self.single {
            folder.join(&self.name)
        } else {
            folder.to_owned()
        }
    }

    pub(super) fn payload(&self, id: usize) -> Result<(&Path, u64)> {
        let entry = self.paths.get(id).context("BT 输出文件编号无效")?;
        ensure!(!entry.padding, "BT 输出清单包含填充文件");
        Ok((&entry.path, entry.len))
    }

    // Each transfer owns its directory. Never grant overwrite permission to
    // a pre-existing destination, even when a torrent has the same name.
    pub fn allocate(&self, directory: &Path, gid: &str) -> Result<PathBuf> {
        fs::create_dir_all(directory)?;
        let base = if self.single {
            Path::new(&self.name)
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| validate_filename(s).is_ok())
                .unwrap_or(&self.name)
        } else {
            &self.name
        };
        for n in 0..10_000 {
            let folder = if n == 0 {
                directory.join(base)
            } else {
                directory.join(format!("{base} ({n})"))
            };
            match fs::create_dir(&folder) {
                Ok(()) => {
                    File::create_new(marker(&folder, gid))?;
                    return Ok(folder);
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        }
        anyhow::bail!("无法创建不重名的种子目录")
    }

    /// Return space already allocated to selected, owned files. Skip padding
    /// and unselected paths without even looking them up.
    pub fn check_resume(&self, folder: &Path, gid: &str, files: Option<&[usize]>) -> Result<u64> {
        check_owner(folder, gid)?;
        Ok(self.check_existing(folder, files, |_, _| Ok(()))?.allocated)
    }

    pub(super) fn check_existing(
        &self,
        folder: &Path,
        files: Option<&[usize]>,
        mut check: impl FnMut(usize, &Path) -> Result<()>,
    ) -> Result<Existing> {
        let mut existing = Existing::default();
        for (id, entry) in self.paths.iter().enumerate() {
            if entry.padding || files.is_some_and(|ids| ids.binary_search(&id).is_err()) {
                continue;
            }
            let mut path = folder.to_owned();
            let mut components = entry.path.iter().peekable();
            while let Some(component) = components.next() {
                path.push(component);
                match fs::symlink_metadata(&path) {
                    Ok(meta) => {
                        ensure!(!linked(&meta), "下载目录含链接，已停止续传");
                        if components.peek().is_none() {
                            ensure!(
                                meta.is_file() && meta.len() <= entry.len,
                                "原下载文件已更换，无法安全续传"
                            );
                            check(id, &path)?;
                            existing.length += meta.len();
                            existing.allocated += crate::engine::disk::allocated(&path, &meta);
                        } else {
                            ensure!(meta.is_dir(), "原下载目录已更换，无法安全续传");
                        }
                    }
                    Err(e) if e.kind() == ErrorKind::NotFound => {
                        existing.missing = true;
                        break;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Ok(existing)
    }
}

// A selection is a download request, never permission to overwrite an existing
// path. Remember only identities actually opened by this job, including files
// the user may deselect and later want to resume.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Outputs {
    directory: Identity,
    pub files: BTreeMap<usize, Identity>,
    // Only an exclusive creation can start a deletion proof. Older,
    // marker-only resumes and interrupted writers have no stamp.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stamps: BTreeMap<usize, Stamp>,
    #[serde(skip)]
    writers: BTreeMap<usize, PathBuf>,
}

impl Outputs {
    pub fn new(folder: &Path) -> Result<Self> {
        Ok(Self {
            directory: directory_identity(folder)?,
            files: BTreeMap::new(),
            stamps: BTreeMap::new(),
            writers: BTreeMap::new(),
        })
    }

    pub fn created(&mut self, id: usize, path: PathBuf, file: &File) -> Result<()> {
        self.files.insert(id, identity(file)?);
        self.stamps.remove(&id);
        self.writers.insert(id, path);
        Ok(())
    }

    // A pause permits the user to edit the same file in place. Resuming
    // download still rechecks pieces, but cannot refresh a stale proof.
    pub fn reopen(&mut self, id: usize, path: PathBuf, len: u64) -> Result<File> {
        ensure!(
            self.files.contains_key(&id),
            "存在不属于此任务的同名文件，已停止续传"
        );
        let unchanged = self.stamps.get(&id).is_some_and(|expected| {
            output::capture(&path).ok().flatten().as_ref() == Some(expected)
        });
        let (file, opened, identity) = open_regular(&path, true)?;
        self.verify(id, identity)?;
        ensure!(opened.len() <= len, "原下载文件已更换，无法安全续传");
        self.stamps.remove(&id);
        if unchanged {
            self.writers.insert(id, path);
        }
        Ok(file)
    }

    // Capture last-write time only after rqbit has closed its write handles.
    // Never re-stamp previously deselected files, or paths of unknown origin.
    pub fn closed(&mut self) {
        for (id, path) in std::mem::take(&mut self.writers) {
            if let Ok(Some(stamp)) = output::capture(&path)
                && self.files.get(&id) == Some(&Identity::from(&stamp))
            {
                self.stamps.insert(id, stamp);
            }
        }
    }

    pub fn check_folder(&self, folder: &Path) -> Result<()> {
        ensure!(
            self.directory == directory_identity(folder)?,
            "原下载目录已更换，无法安全续传"
        );
        Ok(())
    }

    pub fn verify(&self, id: usize, identity: Identity) -> Result<()> {
        ensure!(
            self.files.get(&id) == Some(&identity),
            "存在不属于此任务的同名文件，已停止续传"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(super) struct Identity(u64, u64, u64);

impl From<&Stamp> for Identity {
    fn from(stamp: &Stamp) -> Self {
        let (volume, index, created) = stamp.identity();
        Self(volume, index, created)
    }
}

fn directory_identity(path: &Path) -> Result<Identity> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let entry = fs::symlink_metadata(path)?;
    ensure!(entry.is_dir() && !linked(&entry), "种子目录无效或含链接");
    let file = options.open(path)?;
    let meta = file.metadata()?;
    ensure!(meta.is_dir() && !linked(&meta), "种子目录无效或含链接");
    identity(&file)
}

pub(super) fn identity(file: &File) -> Result<Identity> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, GetFileInformationByHandle,
        };
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file owns the handle and info is a writable output buffer.
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) };
        ensure!(ok != 0, "无法确认 BT 文件身份");
        ensure!(
            info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 || info.nNumberOfLinks == 1,
            "BT 文件已被链接"
        );
        let combine = |hi: u32, lo: u32| u64::from(hi) << 32 | u64::from(lo);
        Ok(Identity(
            info.dwVolumeSerialNumber.into(),
            combine(info.nFileIndexHigh, info.nFileIndexLow),
            combine(
                info.ftCreationTime.dwHighDateTime,
                info.ftCreationTime.dwLowDateTime,
            ),
        ))
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata()?;
        ensure!(!linked(&meta), "BT 文件已被链接");
        let created = meta
            .created()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
        Ok(Identity(
            meta.dev(),
            meta.ino(),
            created.map_or(0, |d| d.as_nanos() as u64),
        ))
    }
    #[cfg(not(any(windows, unix)))]
    anyhow::bail!("此平台不支持 BT 文件身份校验")
}

// Recheck existing payload and cache files on the opened handle. A hard link
// can point outside the transfer folder even if the name itself is safe.
pub(super) fn open_regular(path: &Path, write: bool) -> Result<(File, fs::Metadata, Identity)> {
    let entry = fs::symlink_metadata(path)?;
    ensure!(entry.is_file() && !linked(&entry), "BT 文件无效");
    let mut options = File::options();
    options.read(true).write(write);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let opened = file.metadata()?;
    ensure!(opened.is_file() && !linked(&opened), "BT 文件无效");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        ensure!(
            (entry.dev(), entry.ino()) == (opened.dev(), opened.ino()),
            "BT 文件已更换"
        );
    }
    let id = identity(&file)?;
    Ok((file, opened, id))
}

pub(super) fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Windows mount points and junctions are also reparse points.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.is_symlink() || (meta.is_file() && meta.nlink() > 1)
    }
    #[cfg(not(any(unix, windows)))]
    {
        meta.is_symlink()
    }
}

fn marker(folder: &Path, gid: &str) -> PathBuf {
    folder.join(format!(".peregrine-falcon-{gid}"))
}

fn owned(folder: &Path, gid: &str) -> bool {
    fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir() && !linked(&m))
        && fs::symlink_metadata(marker(folder, gid))
            .is_ok_and(|m| m.is_file() && !linked(&m) && m.len() == 0)
}

pub(super) fn check_owner(folder: &Path, gid: &str) -> Result<()> {
    ensure!(owned(folder, gid), "原下载目录已更换，无法安全续传");
    Ok(())
}

pub(super) fn release_marker(folder: &Path, gid: &str) {
    if owned(folder, gid) {
        let _ = fs::remove_file(marker(folder, gid));
    }
}
