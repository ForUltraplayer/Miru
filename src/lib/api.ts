/**
 * @file lib/api.ts
 * @brief Rust 백엔드 IPC 명령 · 이벤트 타입과 호출 래퍼
 */
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type ConnectionKind = "usb" | "wifi";

export type DeviceInfo = {
  serial: string;
  state: string;
  model: string | null;
  connection: ConnectionKind;
  /** 같은 폰으로 합친 다른 Wi-Fi 시리얼(`IP:포트` · `…._adb-tls-connect._tcp`). 연결 해제 시 함께 정리. */
  aliasSerials: string[];
};

export type DisconnectResult = {
  disconnected: string[];
  /** mDNS 시리얼을 끊음: 폰 무선 디버깅이 켜져 있으면 adb가 다시 자동 연결할 수 있음. */
  autoReconnectPossible: boolean;
};

export type FileEntry = {
  name: string;
  path: string;
  isDir: boolean;
  size: number;
  /** 폰 현지 시각 `YYYY-MM-DD HH:MM`. */
  modifiedAt: string;
  /** 확장자 기준 종류(아이콘 구분). */
  kind: FileKind;
};

export type FileKind = "dir" | "image" | "video" | "audio" | "document" | "archive" | "other";

export type ConflictPolicy = "rename" | "overwrite" | "skip";

export type TransferProgress = {
  jobId: string;
  kind: "upload" | "download";
  currentFile: string | null;
  fileIndex: number;
  fileCount: number;
  /** 전체 진행률(0~100): 다중 파일 시 완료 파일과 현재 파일 진행률을 합산. */
  percent: number;
  /** 현재 파일 내부 진행률(0~100). */
  filePercent: number | null;
  done: boolean;
  cancelled: boolean;
  /** 실패 항목 요약(건너뜀 제외). */
  error: string | null;
  /** 이름 충돌로 건너뛴 항목 수. */
  skippedCount: number;
};

export type AppConfig = {
  turnScreenOffOnStart: boolean;
  powerOffOnClose: boolean;
  koreanImeAssist: boolean;
  koreanImeRestore: boolean;
  koreanHangulKeyRemap: boolean;
  audioEnabled: boolean;
  alwaysOnTop: boolean;
  maxSize: number | null;
  maxFps: number;
  videoBitRate: string;
  /** 백엔드만 갱신(최신순 최대 5개). save_config는 이 값을 무시한다. */
  recentWirelessDevices: RecentWirelessDevice[];
  minimizeToTrayOnClose: boolean;
  stopMirrorsOnExit: boolean;
};

export type RecentWirelessDevice = {
  addr: string;
  model: string | null;
  hardwareSerial?: string | null;
  lastConnectedAt: number;
};

export type QrSession = {
  sessionId: string;
  qrSvg: string;
  timeoutSec: number;
};

export type QrStage = "pairing" | "connecting" | "connected" | "paired_need_connect" | "timeout" | "error";

export type QrStatus = {
  sessionId: string;
  stage: QrStage;
  message: string | null;
  serial: string | null;
  ip: string | null;
};

export type ManualConnectInput = { pairAddr?: string; code?: string; connectAddr: string };

export type MirrorState = "starting" | "running" | "stopped" | "error";

export type MirrorStatus = {
  serial: string;
  state: MirrorState;
  pid: number | null;
  screenOn: boolean;
  error: string | null;
  warning: string | null;
};

export type TrackerStatus = {
  state: "connecting" | "running" | "retrying" | "failed";
  attempt: number;
  maxAttempts: number;
  message: string | null;
};

/** off: 설정 OFF · standby: UHID 미러링 없음 · active: 훅 동작 · error: 훅 등록 실패(미러링은 계속). keyRemap: 한/영 키 변환 훅 등록 여부. */
export type ImeStatus = {
  state: "off" | "standby" | "active" | "error";
  message: string | null;
  keyRemap: boolean;
};

export type BundleInfo = {
  binDir: string;
  scrcpyVersion: string;
  adbVersion: string;
};

export const MAX_SIZE_CHOICES: readonly (number | null)[] = [null, 1920, 1600, 1280];
export const MAX_FPS_CHOICES: readonly number[] = [60, 120];
export const BIT_RATE_CHOICES: readonly string[] = ["8M", "12M", "16M"];

export const api = {
  listDevices: () => invoke<DeviceInfo[]>("list_devices"),
  getTrackerStatus: () => invoke<TrackerStatus>("get_tracker_status"),
  retryTracker: () => invoke<void>("retry_tracker"),
  getConfig: () => invoke<AppConfig>("get_config"),
  saveConfig: (config: AppConfig) => invoke<AppConfig>("save_config", { config }),
  listMirrors: () => invoke<MirrorStatus[]>("list_mirrors"),
  startMirror: (serial: string) => invoke<{ pid: number; serial: string }>("start_mirror", { serial }),
  stopMirror: (serial: string) => invoke<void>("stop_mirror", { serial }),
  setPhoneScreen: (serial: string, on: boolean) => invoke<void>("set_phone_screen", { serial, on }),
  openHardKeyboardSettings: (serial: string) => invoke<void>("open_hard_keyboard_settings", { serial }),
  getBundleInfo: () => invoke<BundleInfo>("get_bundle_info"),
  getImeStatus: () => invoke<ImeStatus>("get_ime_status"),
  startQrPairing: () => invoke<QrSession>("start_qr_pairing"),
  cancelQrPairing: (sessionId: string) => invoke<void>("cancel_qr_pairing", { sessionId }),
  manualPairConnect: (input: ManualConnectInput) => invoke<DeviceInfo>("manual_pair_connect", input),
  reconnectRecentWirelessDevice: (addr: string, hardwareSerial?: string | null) =>
    invoke<DeviceInfo>("reconnect_recent_wireless_device", { addr, hardwareSerial: hardwareSerial ?? undefined }),
  disconnectDevice: (serial: string) => invoke<DisconnectResult>("disconnect_device", { serial }),
  removeRecentWirelessDevice: (addr: string) => invoke<RecentWirelessDevice[]>("remove_recent_wireless_device", { addr }),
  fsList: (serial: string, path: string) => invoke<FileEntry[]>("fs_list", { serial, path }),
  fsUpload: (serial: string, localPaths: string[], remoteDir: string, conflictPolicy: ConflictPolicy = "rename") =>
    invoke<{ jobId: string }>("fs_upload", { serial, localPaths, remoteDir, conflictPolicy }),
  fsDownload: (serial: string, remotePaths: string[], localDir: string) =>
    invoke<{ jobId: string }>("fs_download", { serial, remotePaths, localDir }),
  fsCancelTransfer: (jobId: string) => invoke<boolean>("fs_cancel_transfer", { jobId }),
  fsMkdir: (serial: string, parentPath: string, name: string) => invoke<string>("fs_mkdir", { serial, parentPath, name }),
  fsRename: (serial: string, path: string, newName: string) => invoke<string>("fs_rename", { serial, path, newName }),
  fsDelete: (serial: string, paths: string[]) => invoke<void>("fs_delete", { serial, paths }),
  /** 이미지 data URL(`maxPx` 96 목록 · 1280 미리보기). 미지원 확장자 · 20 MiB 초과 · 실패는 null. */
  fsThumbnail: (serial: string, entry: FileEntry, maxPx: 96 | 1280) =>
    invoke<string | null>("fs_thumbnail", { serial, path: entry.path, size: entry.size, modifiedAt: entry.modifiedAt, maxPx }),
};

export const events = {
  onDevicesChanged: (cb: (devices: DeviceInfo[]) => void): Promise<UnlistenFn> =>
    listen<DeviceInfo[]>("devices:changed", (e) => cb(e.payload)),
  onMirrorStatus: (cb: (status: MirrorStatus) => void): Promise<UnlistenFn> =>
    listen<MirrorStatus>("mirror:status", (e) => cb(e.payload)),
  onTrackerStatus: (cb: (status: TrackerStatus) => void): Promise<UnlistenFn> =>
    listen<TrackerStatus>("tracker:status", (e) => cb(e.payload)),
  onImeStatus: (cb: (status: ImeStatus) => void): Promise<UnlistenFn> =>
    listen<ImeStatus>("ime:status", (e) => cb(e.payload)),
  onQrStatus: (cb: (status: QrStatus) => void): Promise<UnlistenFn> => listen<QrStatus>("qr:status", (e) => cb(e.payload)),
  onRecentWireless: (cb: (list: RecentWirelessDevice[]) => void): Promise<UnlistenFn> =>
    listen<RecentWirelessDevice[]>("wireless:recent", (e) => cb(e.payload)),
  onFsProgress: (cb: (p: TransferProgress) => void): Promise<UnlistenFn> =>
    listen<TransferProgress>("fs:progress", (e) => cb(e.payload)),
  /** 트레이 메뉴 동작 실패 등 백엔드가 화면에 알릴 문구. */
  onAppNotice: (cb: (message: string) => void): Promise<UnlistenFn> => listen<string>("app:notice", (e) => cb(e.payload)),
};

/** invoke 오류는 Rust의 `Err(String)`이 문자열로 전달된다. */
export const errorText = (e: unknown): string => (typeof e === "string" ? e : e instanceof Error ? e.message : String(e));

export const qualitySummary = (c: AppConfig): string => `${c.maxSize === null ? "원본" : c.maxSize} · ${c.maxFps}fps`;

export const deviceLabel = (d: DeviceInfo): string => d.model ?? d.serial;
