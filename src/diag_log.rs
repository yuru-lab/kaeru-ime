//! Only fixed events may cross the diagnostic boundary.
//!
//! ```compile_fail,E0308
//! use kaeru_ime::diag_log::LogEvent;
//! let _ = LogEvent::ProcessExit { code: String::from("input") };
//! ```
//!
//! ```compile_fail,E0603
//! use kaeru_ime::diag_log::Value;
//! ```

use chrono::{DateTime, NaiveDate, Utc};
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::panic::Location;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime};

macro_rules! codes {
    ($name:ident { $($variant:ident => $code:literal),+ $(,)? }) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub enum $name { $($variant),+ }
        impl $name {
            pub fn code(self) -> &'static str {
                match self { $(Self::$variant => $code),+ }
            }
        }
    }
}

codes!(Mode { Ibus => "ibus", Stdio => "ibus_stdio", TsfServer => "tsf_server" });
codes!(Step {
    Dictionary => "dictionary", KanjiLexicon => "kanji_lexicon", VocabLexicon => "vocab_lexicon",
    LlamaLibrary => "llama_library", Model => "model", Graph => "graph", English => "english",
    Rescorer => "rescorer", Options => "options", Ibus => "ibus",
});
codes!(Outcome { Ok => "ok", Skipped => "skipped" });
codes!(Store { Config => "config", Learning => "learning", Stats => "stats" });
codes!(Route {
    Neural => "neural", Dictionary => "dictionary", Mixed => "mixed", Ascii => "ascii", Rescue => "rescue",
});
codes!(Ai {
    Skipped => "skipped", Pending => "pending", Used => "used", Deadline => "deadline", Failed => "failed",
});
codes!(Op {
    Parse => "parse", KeyEvent => "key_event", Poll => "poll", CandidateClicked => "candidate_clicked",
    Reconvert => "reconvert", Read => "read", Write => "write", LiveConvert => "live_convert",
});
codes!(IpcOp {
    Connect => "connect", Disconnect => "disconnect", Create => "create", Read => "read",
    Write => "write", Security => "security",
});

macro_rules! causes {
    ($($variant:ident => ($code:literal, $meaning:literal, $action:literal)),+ $(,)?) => {
        codes!(Cause { $($variant => $code),+ });
        impl Cause {
            pub const ALL: &'static [Self] = &[$(Self::$variant),+];
            pub fn meaning(self) -> &'static str {
                match self { $(Self::$variant => $meaning),+ }
            }
            pub fn action(self) -> &'static str {
                match self { $(Self::$variant => $action),+ }
            }
        }
    }
}

causes! {
    FileMissing => ("file_missing", "必要なファイルが見つかりません。", "該当するファイルの配置先を確認し、不足するモデルは download-model で取得してください。"),
    NotAModelFile => ("not_a_model_file", "モデルの形式が GGUF ではありません。", "GGUF ファイルを指定してください。"),
    LibraryRefused => ("library_refused", "共有ライブラリを読み込めません。", "ライブラリと依存ファイルの配置と CPU 対応を確認してください。"),
    IncompatibleLibrary => ("incompatible_library", "必要な関数がライブラリにありません。", "同じリリースに含まれるライブラリを使用してください。"),
    LexiconCorrupt => ("lexicon_corrupt", "辞書データを解釈できません。", "対応する .klex ファイルを再配置してください。"),
    InvalidCommand => ("invalid_command", "入力要求を解析できません。", "クライアントとサーバーのバージョンを揃えてください。"),
    InvalidOptions => ("invalid_options", "起動オプションが不正です。", "起動引数を --help と照合してください。"),
    ModelRejected => ("model_rejected", "推論エンジンがモデルを読み込めません。", "モデルの互換性と空きメモリを確認してください。"),
    ModelContextFailed => ("model_context_failed", "モデルの推論領域を初期化できません。", "GPU 設定と空きメモリを確認してください。"),
    ModelBatchFailed => ("model_batch_failed", "推論バッチを確保できません。", "空きメモリを増やして再起動してください。"),
    InvalidDictionary => ("invalid_dictionary", "ユーザー辞書を読み込めません。", "辞書の形式と文字コードを確認してください。"),
    InvalidGraph => ("invalid_graph", "関連語グラフを読み込めません。", "knowledge.kgraph を再配置してください。"),
    InvalidEnglish => ("invalid_english", "英語補助辞書を読み込めません。", "英語辞書ファイルを確認してください。"),
    UnsupportedPlatform => ("unsupported_platform", "この OS では指定の入力方式を使えません。", "OS に対応したランチャーを使ってください。"),
    InvalidConfig => ("invalid_config", "設定ファイルを解析できません。", "config.json の構文と値を確認してください。"),
    Vault => ("vault", "保管庫を更新できません。", "鍵と保管庫のアクセス権を確認してください。"),
    Serialization => ("serialization", "保存データを JSON に変換できません。", "失敗した保存先とバージョンを報告してください。"),
    PipeBroken => ("pipe_broken", "通信相手が接続を閉じました。", "繰り返す場合はクライアントと IME を再起動してください。"),
    IbusUnavailable => ("ibus_unavailable", "IBus に接続できません。", "ibus-daemon と D-Bus の起動を確認してください。"),
    IbusRegistration => ("ibus_registration", "IBus のエンジンを登録できません。", "コンポーネントの登録設定を確認し IBus を再起動してください。"),
    ReadingTooLong => ("reading_too_long", "読みが文字数の上限を超えました。", "短く区切って変換してください。"),
    ContextTooLong => ("context_too_long", "周辺テキストが長すぎます。", "クライアントが送る文脈の長さを確認してください。"),
    ControlCharacter => ("control_character", "読みか文脈に制御文字があります。", "タブや改行を除いて変換してください。"),
    InvalidCandidate => ("invalid_candidate", "指定した候補を選べません。", "候補一覧を開き直してください。"),
    NoActiveConversion => ("no_active_conversion", "変換が終了しています。", "再変換してから選択してください。"),
    InvalidSegment => ("invalid_segment", "指定した文節や境界が無効です。", "変換をやり直してください。"),
    Deadline => ("deadline", "制限時間内に変換できませんでした。", "負荷を確認し、短い読みで試してください。"),
    WorkerUnavailable => ("worker_unavailable", "推論処理を開始できません。", "IME を再起動し、直前の panic を確認してください。"),
    StaleRevision => ("stale_revision", "要求した変換は既に更新されました。", "最新の入力で変換し直してください。"),
    BridgePoisoned => ("bridge_poisoned", "入力処理が中断され状態を共有できません。", "IME を再起動し直前の panic を確認してください。"),
    LineTooLong => ("line_too_long", "要求が通信サイズの上限を超えました。", "クライアント側で要求を分割してください。"),
    ConversionFailed => ("conversion_failed", "変換処理が失敗しました。", "起動時の辞書とモデルの結果を確認してください。"),
    PermissionDenied => ("io:permission_denied", "アクセスが拒否されました。", "対象の読み書き権限を確認してください。"),
    AlreadyExists => ("io:already_exists", "作成先に同名の項目があります。", "ファイルとディレクトリの名前の衝突を確認してください。"),
    NotADirectory => ("io:not_a_directory", "パスの途中にファイルがあります。", "保存先ディレクトリを確認してください。"),
    IsADirectory => ("io:is_a_directory", "ファイルの場所にディレクトリがあります。", "指定したファイル名を確認してください。"),
    StorageFull => ("io:storage_full", "ディスクの空き容量がありません。", "保存先に空き容量を確保してください。"),
    ReadOnly => ("io:read_only_filesystem", "保存先が読み取り専用です。", "書き込み可能な保存先を設定してください。"),
    InvalidInput => ("io:invalid_input", "OS が指定を受け付けません。", "ファイル名と起動オプションを確認してください。"),
    InvalidData => ("io:invalid_data", "読み込んだデータの形式が不正です。", "対象の形式と文字コードを確認してください。"),
    WriteZero => ("io:write_zero", "出力先に書き込めません。", "出力先の空き容量と接続状態を確認してください。"),
    UnexpectedEof => ("io:unexpected_eof", "必要な長さを読み込む前に入力が終了しました。", "データの欠損と接続状態を確認してください。"),
    TimedOut => ("io:timed_out", "入出力が時間内に完了しません。", "対象の応答を確認してください。"),
    OutOfMemory => ("io:out_of_memory", "入出力に必要なメモリを確保できません。", "メモリを確保して再試行してください。"),
    InvalidFilename => ("io:invalid_filename", "ファイル名が無効または長すぎます。", "保存先のファイル名とパス長を確認してください。"),
    FileTooLarge => ("io:file_too_large", "保存先のファイルサイズ上限を超えました。", "ファイルシステムの上限を確認してください。"),
    Interrupted => ("io:interrupted", "入出力が中断されました。", "操作をやり直してください。"),
    ResourceBusy => ("io:resource_busy", "対象が使用中です。", "対象を使用している別のプロセスを終了してください。"),
    WouldBlock => ("io:would_block", "入出力の準備が整っていません。", "接続相手の応答を確認してください。"),
    Unsupported => ("io:unsupported", "保存先が操作に対応していません。", "ローカルの保存先を指定してください。"),
    QuotaExceeded => ("io:quota_exceeded", "保存容量の割り当てを超えました。", "ユーザーごとの空き容量を確認してください。"),
    NotConnected => ("io:not_connected", "通信相手と接続されていません。", "IME の起動状態と接続を確認してください。"),
    ConnectionRefused => ("io:connection_refused", "接続を拒否されました。", "相手のプロセスとアクセス権を確認してください。"),
    TooManyLinks => ("io:too_many_links", "ファイルのリンク数が上限に達しました。", "保存先のリンク数を確認してください。"),
    CrossesDevices => ("io:crosses_devices", "保存先が複数のファイルシステムにまたがっています。", "同じドライブに作業ファイルと保存先を置いてください。"),
    DirectoryNotEmpty => ("io:directory_not_empty", "空でないディレクトリがあります。", "保存先のディレクトリ名を確認してください。"),
    Deadlock => ("io:deadlock", "ファイルロックが競合しています。", "同じファイルの使用状況を確認してください。"),
    NotSeekable => ("io:not_seekable", "ファイルの読み取り位置を変更できません。", "通常のファイルを指定してください。"),
    FilesystemLoop => ("io:filesystem_loop", "リンクの参照回数が上限に達しました。", "保存先や辞書のシンボリックリンクの循環を解消してください。"),
    TooManyOpenFiles => ("io:too_many_open_files", "開いているファイル数が上限に達しました。", "不要なファイルを閉じて再試行してください。"),
    DeviceIo => ("io:input_output_error", "デバイスとの入出力に失敗しました。", "ストレージの接続と状態を確認してください。"),
    ConnectionAborted => ("io:connection_aborted", "接続が中断されました。", "通信相手の動作を確認してください。"),
    ConnectionReset => ("io:connection_reset", "通信相手が接続をリセットしました。", "通信相手の再起動の有無を確認してください。"),
    StaleHandle => ("io:stale_network_file_handle", "ファイルの参照が失効しました。", "保存先を再接続してください。"),
    HostUnreachable => ("io:host_unreachable", "保存先ホストに到達できません。", "ローカルの保存先を指定してください。"),
    NetworkUnreachable => ("io:network_unreachable", "保存先ネットワークに到達できません。", "ローカルの保存先を指定してください。"),
    NetworkDown => ("io:network_down", "保存先のネットワークが停止しています。", "ローカルの保存先を指定してください。"),
    AddressInUse => ("io:addr_in_use", "接続先のアドレスが使用中です。", "重複して起動しているプロセスを確認してください。"),
    AddressUnavailable => ("io:addr_not_available", "指定されたアドレスを利用できません。", "接続先が利用可能か確認してください。"),
    ArgumentListTooLong => ("io:argument_list_too_long", "OS が扱える引数の長さを超えました。", "起動引数の長さを確認してください。"),
    UnclassifiedIo => ("io:uncategorized", "OS の入出力エラーに対応する分類がありません。", "対象の操作と OS のシステムログを照合してください。"),
}

impl Cause {
    pub fn from_io(error: &io::Error) -> Self {
        use io::ErrorKind::*;
        // These ErrorKind variants are still unstable. Keep raw OS values out of log fields.
        #[cfg(unix)]
        match error.raw_os_error() {
            Some(libc::ELOOP) => return Self::FilesystemLoop,
            Some(libc::EMFILE | libc::ENFILE) => return Self::TooManyOpenFiles,
            Some(libc::EIO) => return Self::DeviceIo,
            _ => {}
        }
        #[cfg(windows)]
        match error.raw_os_error() {
            Some(1921) => return Self::FilesystemLoop, // ERROR_CANT_RESOLVE_FILENAME
            Some(4) => return Self::TooManyOpenFiles,
            Some(1117) => return Self::DeviceIo, // ERROR_IO_DEVICE
            _ => {}
        }
        match error.kind() {
            NotFound => Self::FileMissing,
            PermissionDenied => Self::PermissionDenied,
            BrokenPipe => Self::PipeBroken,
            ConnectionReset => Self::ConnectionReset,
            ConnectionAborted => Self::ConnectionAborted,
            StaleNetworkFileHandle => Self::StaleHandle,
            HostUnreachable => Self::HostUnreachable,
            NetworkUnreachable => Self::NetworkUnreachable,
            NetworkDown => Self::NetworkDown,
            AddrInUse => Self::AddressInUse,
            AddrNotAvailable => Self::AddressUnavailable,
            ArgumentListTooLong => Self::ArgumentListTooLong,
            AlreadyExists => Self::AlreadyExists,
            NotADirectory => Self::NotADirectory,
            IsADirectory => Self::IsADirectory,
            StorageFull => Self::StorageFull,
            ReadOnlyFilesystem => Self::ReadOnly,
            InvalidInput => Self::InvalidInput,
            InvalidData => Self::InvalidData,
            WriteZero => Self::WriteZero,
            UnexpectedEof => Self::UnexpectedEof,
            TimedOut => Self::TimedOut,
            OutOfMemory => Self::OutOfMemory,
            InvalidFilename => Self::InvalidFilename,
            FileTooLarge => Self::FileTooLarge,
            Interrupted => Self::Interrupted,
            ResourceBusy => Self::ResourceBusy,
            WouldBlock => Self::WouldBlock,
            Unsupported => Self::Unsupported,
            QuotaExceeded => Self::QuotaExceeded,
            NotConnected => Self::NotConnected,
            ConnectionRefused => Self::ConnectionRefused,
            TooManyLinks => Self::TooManyLinks,
            CrossesDevices => Self::CrossesDevices,
            DirectoryNotEmpty => Self::DirectoryNotEmpty,
            Deadlock => Self::Deadlock,
            NotSeekable => Self::NotSeekable,
            ExecutableFileBusy => Self::ResourceBusy,
            _ => Self::UnclassifiedIo,
        }
    }
}

impl Store {
    pub(crate) fn write_failed(self, cause: Cause) {
        log(LogEvent::StoreWriteFailed { store: self, cause });
    }

    pub(crate) fn io_failed(self, error: &io::Error) {
        self.write_failed(Cause::from_io(error));
    }
}

pub enum LogEvent {
    ProcessStart {
        mode: Mode,
    },
    StartupStep {
        step: Step,
        elapsed: Duration,
        outcome: Outcome,
    },
    StartupFailed {
        step: Step,
        elapsed: Duration,
        cause: Cause,
    },
    Ready,
    ProcessExit {
        code: i32,
    },
    RequestFailed {
        op: Op,
        cause: Cause,
    },
    ConfigReload {
        cause: Option<Cause>,
    },
    StoreWriteFailed {
        store: Store,
        cause: Cause,
    },
    SlowConversion {
        route: Route,
        reading_len: usize,
        candidates: usize,
        elapsed: Duration,
        ai: Ai,
    },
    Ipc {
        op: IpcOp,
        cause: Option<Cause>,
    },
}

pub struct LogInit {
    pub dir: PathBuf,
    pub slow_conversion_ms: u64,
}

static CONFIG: OnceLock<LogInit> = OnceLock::new();
static WRITE: Mutex<()> = Mutex::new(());

pub fn init(config: LogInit) {
    init_at(&CONFIG, config, now().date_naive());
}

fn init_at(slot: &OnceLock<LogInit>, config: LogInit, today: NaiveDate) {
    slot.get_or_init(|| {
        if let Ok(dir) = LogDir::open(&config.dir) {
            dir.prune(today);
        }
        config
    });
}

fn now() -> DateTime<Utc> {
    SystemTime::now().into()
}

pub fn log(event: LogEvent) {
    if let Some(cfg) = CONFIG.get() {
        if let LogEvent::SlowConversion { elapsed, .. } = &event {
            if *elapsed < Duration::from_millis(cfg.slow_conversion_ms) {
                return;
            }
        }
        let _guard = WRITE.lock().unwrap_or_else(|e| e.into_inner());
        let _ = cfg.append(now(), Value::Event(event));
    }
}

pub fn install_panic_hook() {
    std::panic::set_hook(Box::new(|info| {
        if let (Some(cfg), Ok(_guard)) = (CONFIG.get(), WRITE.try_lock()) {
            let _ = cfg.append(now(), Value::Panic(info.location()));
        }
    }));
}

enum Value<'a> {
    Event(LogEvent),
    Panic(Option<&'a Location<'a>>),
}

impl std::fmt::Display for Value<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use LogEvent::*;
        let event = match self {
            Value::Event(event) => event,
            Value::Panic(Some(location)) => {
                let file = location
                    .file()
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or_default();
                return write!(f, "ERROR panic file={file} line={}", location.line());
            }
            Value::Panic(None) => return f.write_str("ERROR panic"),
        };
        match event {
            ProcessStart { mode } => {
                write!(
                    f,
                    "INFO process_start mode={} version={} os={} arch={}",
                    mode.code(),
                    env!("CARGO_PKG_VERSION"),
                    std::env::consts::OS,
                    std::env::consts::ARCH
                )
            }
            StartupStep {
                step,
                elapsed,
                outcome,
            } => {
                write!(
                    f,
                    "INFO startup_step step={} outcome={} ms={}",
                    step.code(),
                    outcome.code(),
                    elapsed.as_millis()
                )
            }
            StartupFailed {
                step,
                elapsed,
                cause,
            } => {
                write!(
                    f,
                    "ERROR startup_step step={} outcome=failed cause={} ms={}",
                    step.code(),
                    cause.code(),
                    elapsed.as_millis()
                )
            }
            Ready => f.write_str("INFO ready"),
            ProcessExit { code } => {
                write!(f, "INFO process_exit code={code}")
            }
            RequestFailed { op, cause } => {
                write!(
                    f,
                    "WARN request_failed op={} cause={}",
                    op.code(),
                    cause.code()
                )
            }
            ConfigReload { cause: None } => f.write_str("INFO config_reload outcome=ok"),
            ConfigReload { cause: Some(cause) } => {
                write!(
                    f,
                    "WARN config_reload outcome=failed cause={}",
                    cause.code()
                )
            }
            StoreWriteFailed { store, cause } => {
                write!(
                    f,
                    "WARN store_write_failed store={} cause={}",
                    store.code(),
                    cause.code()
                )
            }
            SlowConversion {
                route,
                reading_len,
                candidates,
                elapsed,
                ai,
            } => {
                write!(f, "WARN slow_conversion route={} reading_len={reading_len} candidates={candidates} ms={} ai={}",
                    route.code(), elapsed.as_millis(), ai.code())
            }
            Ipc { op, cause: None } => {
                write!(f, "INFO ipc op={}", op.code())
            }
            Ipc {
                op,
                cause: Some(cause),
            } => {
                write!(f, "WARN ipc op={} cause={}", op.code(), cause.code())
            }
        }
    }
}

fn regular(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return false;
        }
    }
    !meta.is_symlink()
}

// Pin the directory across name checks and mutations, even if "logs" is renamed.
struct LogDir<'a> {
    path: &'a Path,
    _handle: fs::File,
}

impl<'a> LogDir<'a> {
    fn open(path: &'a Path) -> io::Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // BACKUP_SEMANTICS opens directories. Deny FILE_SHARE_DELETE until completion.
            options.custom_flags(0x02000000 | 0x00200000).share_mode(3);
        }
        let handle = options.open(path)?;
        let meta = handle.metadata()?;
        if !meta.is_dir() || !regular(&meta) {
            return Err(io::ErrorKind::NotADirectory.into());
        }
        Ok(Self {
            path,
            _handle: handle,
        })
    }

    fn remove(&self, name: &str) {
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let Ok(name) = std::ffi::CString::new(name) else {
                return;
            };
            let fd = self._handle.as_raw_fd();
            let mut info = std::mem::MaybeUninit::uninit();
            // SAFETY: both handles live through unlinkat. Only successful fstatat initializes info.
            unsafe {
                if libc::fstatat(
                    fd,
                    name.as_ptr(),
                    info.as_mut_ptr(),
                    libc::AT_SYMLINK_NOFOLLOW,
                ) == 0
                    && info.assume_init().st_mode & libc::S_IFMT == libc::S_IFREG
                {
                    libc::unlinkat(fd, name.as_ptr(), 0);
                }
            }
        }
        #[cfg(windows)]
        let _ = fs::remove_file(self.path.join(name));
    }

    fn daily_file(&self, name: &str) -> io::Result<fs::File> {
        #[cfg(unix)]
        {
            use std::os::fd::{AsRawFd, FromRawFd};
            let name = std::ffi::CString::new(name)?;
            let flags = libc::O_RDWR
                | libc::O_APPEND
                | libc::O_CREAT
                | libc::O_CLOEXEC
                | libc::O_NOFOLLOW
                | libc::O_NONBLOCK;
            // SAFETY: both arguments live through openat. Transfer the new descriptor exactly once.
            unsafe {
                let fd = libc::openat(self._handle.as_raw_fd(), name.as_ptr(), flags, 0o600);
                if fd < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(fs::File::from_raw_fd(fd))
            }
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            OpenOptions::new()
                .read(true)
                .append(true)
                .create(true)
                .custom_flags(0x00200000) // FILE_FLAG_OPEN_REPARSE_POINT
                .open(self.path.join(name))
        }
    }

    fn prune(&self, today: NaiveDate) {
        let Ok(files) = fs::read_dir(self.path) else {
            return;
        };
        for entry in files.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(date) = name
                .strip_prefix("kaeru-")
                .and_then(|s| s.strip_suffix(".log"))
            else {
                continue;
            };
            let Ok(day) = date.parse::<NaiveDate>() else {
                continue;
            };
            if date.len() == 10
                && date == day.to_string()
                && (today - day).num_days() >= 7
                && entry.metadata().is_ok_and(|m| m.is_file() && regular(&m))
            {
                self.remove(name);
            }
        }
    }
}

impl LogInit {
    fn append(&self, now: DateTime<Utc>, value: Value<'_>) -> io::Result<()> {
        const LIMIT: u64 = 1024 * 1024;
        const MARKER: &[u8; 12] = b" log_capped\n";
        fs::create_dir_all(&self.dir)?;
        let dir = LogDir::open(&self.dir)?;
        let day = now.date_naive();
        let name = format!("kaeru-{day}.log");
        match fs::symlink_metadata(self.dir.join(&name)) {
            Ok(m) if !m.is_file() || !regular(&m) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => dir.prune(day),
            Err(e) => return Err(e),
            _ => {}
        }
        let mut file = dir.daily_file(&name)?;
        if file.try_lock().is_err() {
            return Ok(());
        }
        let meta = file.metadata()?;
        if !meta.is_file() || !regular(&meta) {
            return Ok(());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            if meta.nlink() != 1 {
                return Ok(());
            }
        }
        let len = meta.len();
        if len >= LIMIT {
            return Ok(());
        }
        if len >= MARKER.len() as u64 {
            let mut tail = [0; MARKER.len()];
            file.seek(SeekFrom::End(-(MARKER.len() as i64)))?;
            file.read_exact(&mut tail)?;
            if tail == *MARKER {
                return Ok(());
            }
        }
        let prefix = format!(
            "{} pid={}",
            now.format("%Y-%m-%dT%H:%M:%S%.3fZ"),
            std::process::id()
        );
        let line = format!("{prefix} {value}\n");
        // Leave room for a marker even if the next writer has a ten-digit PID.
        if len + line.len() as u64 + 64 <= LIMIT {
            file.write_all(line.as_bytes())
        } else {
            let marker = format!("{prefix} WARN log_capped\n");
            if len + marker.len() as u64 <= LIMIT {
                file.write_all(marker.as_bytes())?;
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn every_cause_explains_itself() {
        let mut codes = HashSet::new();
        assert!(
            !Cause::ALL.is_empty(),
            "no cause codes defined; add the diagnostic catalogue"
        );
        for &cause in Cause::ALL {
            let code = cause.code();
            assert!(
                codes.insert(code),
                "duplicate diagnostic code {code}; give {cause:?} its own code"
            );
            assert!(
                !matches!(code, "" | "error" | "unknown" | "other"),
                "replace {cause:?} catch-all {code:?} with a specific diagnosis"
            );
            assert!(
                !cause.meaning().trim().is_empty(),
                "explain what {code} means"
            );
            assert!(
                !cause.action().trim().is_empty(),
                "explain how to resolve {code}"
            );
        }
    }

    #[test]
    fn old_logs_are_deleted_and_size_is_capped() {
        let dir = std::env::temp_dir().join(format!(
            "kaeru-log-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let cfg = LogInit {
            dir: dir.clone(),
            slow_conversion_ms: 100,
        };
        let today = "2026-03-04T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let old = dir.join("kaeru-2026-02-24.log");
        let recent = dir.join("kaeru-2026-02-26.log");
        let invalid = dir.join("kaeru-2025-02-30.log");
        for path in [&old, &recent, &invalid] {
            fs::write(path, []).unwrap();
        }
        let slot = OnceLock::new();
        init_at(&slot, cfg, today.date_naive());
        let cfg = slot.get().expect("initialization should enable the log");
        assert!(!old.exists(), "8-day-old file remains; prune on init");
        assert!(
            recent.exists(),
            "6-day-old file deleted; retain seven UTC days including today"
        );
        let next = today + chrono::Days::new(2);
        cfg.append(next, Value::Event(LogEvent::Ready)).unwrap();
        assert!(
            !recent.exists(),
            "expired log remains; prune when creating a new day"
        );
        assert!(
            invalid.exists(),
            "unrelated file removed; validate the calendar date before pruning"
        );

        let path = dir.join("kaeru-2026-03-06.log");
        assert!(
            fs::read_to_string(&path).unwrap().contains(" ready\n"),
            "expected a ready event before the cap"
        );
        fs::write(&path, vec![b'\n'; 1024 * 1024 - 140]).unwrap();
        cfg.append(
            next,
            Value::Event(LogEvent::ProcessStart { mode: Mode::Ibus }),
        )
        .unwrap();
        let capped = fs::read_to_string(&path).unwrap();
        assert_eq!(
            capped.matches(" log_capped\n").count(),
            1,
            "reserve room for one cap marker"
        );
        assert!(
            capped.len() <= 1024 * 1024,
            "daily cap exceeded with {} bytes; reserve the marker",
            capped.len()
        );
        cfg.append(next, Value::Event(LogEvent::Ready)).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().len(),
            capped.len() as u64,
            "reopening a capped log must not append even a shorter event"
        );

        #[cfg(unix)]
        {
            let link = dir.join("logs");
            std::os::unix::fs::symlink(&dir, &link).unwrap();
            let redirected = LogInit {
                dir: link,
                slow_conversion_ms: 0,
            };
            fs::write(&old, []).unwrap();
            init_at(&OnceLock::new(), redirected, today.date_naive());
            assert!(
                old.exists(),
                "pruning followed a symlink outside logs; reject directory links"
            );
            let target = dir.join("kaeru-2026-03-04.log");
            std::os::unix::fs::symlink(&old, &target).unwrap();
            let _ = cfg.append(today, Value::Event(LogEvent::Ready));
            assert_eq!(
                fs::metadata(old).unwrap().len(),
                0,
                "append followed a symlink; reject file links"
            );
        }
        #[cfg(unix)]
        {
            let logs = dir.join("active");
            let original = dir.join("original");
            fs::create_dir(&logs).unwrap();
            let pinned = LogDir::open(&logs).unwrap();
            let name = "kaeru-2020-01-01.log";
            fs::write(logs.join(name), []).unwrap();
            fs::write(dir.join(name), b"keep").unwrap();
            fs::rename(&logs, &original).unwrap();
            std::os::unix::fs::symlink(&dir, &logs).unwrap();
            pinned.remove(name);
            pinned.daily_file(name).unwrap().write_all(b"log").unwrap();
            assert_eq!(
                fs::read(dir.join(name)).unwrap(),
                b"keep",
                "a directory swap redirected a log mutation"
            );
            assert_eq!(fs::read(original.join(name)).unwrap(), b"log");
        }
        fs::remove_dir_all(dir).unwrap();
    }
}
