/**
 * @file tabs/FilesTab.tsx
 * @brief 파일 탐색기 탭: 대상 기기 선택 · 즐겨찾기 · 경로 빵부스러기 · /sdcard 목록 · 업로드(파일 선택 · 드래그 앤 드롭) ·
 * 다운로드 · 새 폴더 · 이름 변경 · 삭제 확인 모달 · 전송 진행 표시줄과 취소 · 종류별 아이콘 · 이미지 썸네일(화면에 보이는 행만) ·
 * 썸네일 확대 미리보기
 */
import { useCallback, useEffect, useRef, useState, type FormEvent, type MouseEvent, type ReactNode } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { Modal } from "../components/Modal";
import { FileTypeIcon } from "../components/FileTypeIcon";
import {
  ArrowUpIcon,
  CloseIcon,
  DownloadIcon,
  FolderIcon,
  FolderPlusIcon,
  PencilIcon,
  RefreshIcon,
  TrashIcon,
  UploadIcon,
} from "../components/Icons";
import {
  api,
  deviceLabel,
  errorText,
  events,
  type ConflictPolicy,
  type DeviceInfo,
  type FileEntry,
  type TransferProgress,
} from "../lib/api";

type Props = {
  devices: DeviceInfo[];
  /** 탭이 보일 때만 목록을 읽고 드롭을 받는다(전송 상태 유지를 위해 탭 전환 시에도 마운트 유지). */
  active: boolean;
  notify: (message: string) => void;
};

const ROOT = "/sdcard";
const FAVORITES = [
  { label: "Download", path: "/sdcard/Download" },
  { label: "DCIM / Camera", path: "/sdcard/DCIM/Camera" },
  { label: "Pictures", path: "/sdcard/Pictures" },
  { label: "Documents", path: "/sdcard/Documents" },
  { label: "/sdcard 전체", path: ROOT },
] as const;

/** 모달 대상 기기(`serial`)와 폴더(`dir`)는 열 때 고정한다. 기기가 바뀌면 모달을 닫는다. */
type Dialog =
  | { kind: "delete"; serial: string; paths: string[] }
  | { kind: "mkdir"; serial: string; dir: string }
  | { kind: "rename"; serial: string; entry: FileEntry }
  | { kind: "conflict"; serial: string; dir: string; localPaths: string[]; conflicts: string[] };

const localBaseName = (p: string): string => p.split(/[\\/]/).pop() ?? p;

const parentPath = (p: string): string => (p === ROOT ? ROOT : p.slice(0, p.lastIndexOf("/")) || ROOT);

function crumbs(path: string): { label: string; path: string }[] {
  const rest = path.slice(ROOT.length).split("/").filter(Boolean);
  return [{ label: "sdcard", path: ROOT }, ...rest.map((seg, i) => ({ label: seg, path: `${ROOT}/${rest.slice(0, i + 1).join("/")}` }))];
}

function formatSize(n: number): string {
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  const exp = Math.min(Math.floor(Math.log(n) / Math.log(1024)), units.length);
  return `${(n / 1024 ** exp).toFixed(exp === 1 ? 0 : 1)} ${units[exp - 1]}`;
}

const btn =
  "inline-flex items-center gap-1.5 rounded-lg border border-slate-300 bg-white px-2.5 py-1.5 text-xs font-medium text-slate-700 hover:bg-slate-50 disabled:cursor-not-allowed disabled:opacity-50";
const linkBtn = "rounded px-1.5 py-0.5 text-xs text-slate-500 hover:bg-slate-100 hover:text-slate-800 disabled:opacity-40";
const iconBtnBase =
  "inline-flex h-7 w-7 items-center justify-center rounded-md text-slate-500 transition-colors focus-visible:outline-2 focus-visible:outline-indigo-500";
const iconBtn = `${iconBtnBase} hover:bg-slate-200/70 hover:text-slate-800`;
const dangerIconBtn = `${iconBtnBase} hover:bg-rose-100 hover:text-rose-600`;

/** 썸네일 동시 요청 수(백엔드도 2건으로 제한, 1건은 다음 차례 대기). */
const THUMB_CONCURRENCY = 3;
const thumbKey = (serial: string, e: FileEntry) => `${serial}|${e.path}|${e.size}|${e.modifiedAt}`;

/** 화면에 들어온 이미지 행만 썸네일을 요청한다. 로드 전 · 실패 시 종류 아이콘. */
function EntryIcon({
  entry,
  src,
  onVisible,
  onHidden,
  onOpen,
}: {
  entry: FileEntry;
  src: string | null | undefined;
  onVisible: (e: FileEntry) => void;
  onHidden: (e: FileEntry) => void;
  onOpen: (e: FileEntry, src: string) => void;
}) {
  const ref = useRef<HTMLSpanElement>(null);
  const wantsThumb = entry.kind === "image" && src === undefined;

  useEffect(() => {
    const el = ref.current;
    if (!el || !wantsThumb) return;
    const io = new IntersectionObserver(
      (records) => (records[records.length - 1].isIntersecting ? onVisible(entry) : onHidden(entry)),
      { rootMargin: "120px 0px" },
    );
    io.observe(el);
    return () => {
      io.disconnect();
      onHidden(entry);
    };
  }, [entry, wantsThumb, onVisible, onHidden]);

  return (
    <span ref={ref} className="flex h-8 w-8 shrink-0 items-center justify-center">
      {src ? (
        <button
          type="button"
          onClick={(ev) => {
            ev.stopPropagation();
            onOpen(entry, src);
          }}
          className="h-8 w-8 overflow-hidden rounded-md ring-1 ring-slate-200 hover:ring-2 hover:ring-indigo-400 focus-visible:outline-2 focus-visible:outline-indigo-500"
          title={`${entry.name} 크게 보기`}
          aria-label={`${entry.name} 크게 보기`}
        >
          <img src={src} alt="" className="h-full w-full animate-[miru-fade_160ms_ease-out] object-cover" />
        </button>
      ) : (
        <FileTypeIcon kind={entry.kind} />
      )}
    </span>
  );
}

type Preview = { serial: string; entry: FileEntry; thumb: string; full: string | null; failed: boolean };

/** 썸네일 확대 미리보기. ESC · 배경 클릭 · 닫기 버튼으로 닫는다. */
function PreviewDialog({ preview, onClose, onDownload }: { preview: Preview | null; onClose: () => void; onDownload: (e: FileEntry) => void }) {
  const ref = useRef<HTMLDialogElement>(null);

  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (preview && !dialog.open) dialog.showModal();
    if (!preview && dialog.open) dialog.close();
  }, [preview]);

  // `closedby` 미지원 WebView 대비: 배경(대화상자 바깥) 클릭 시 닫기.
  const onBackdropClick = (ev: MouseEvent<HTMLDialogElement>) => {
    if ("closedBy" in HTMLDialogElement.prototype || ev.target !== ev.currentTarget) return;
    const r = ev.currentTarget.getBoundingClientRect();
    const inside = r.top <= ev.clientY && ev.clientY <= r.bottom && r.left <= ev.clientX && ev.clientX <= r.right;
    if (!inside) ev.currentTarget.close();
  };

  return (
    <dialog
      ref={ref}
      {...({ closedby: "any" } as Record<string, string>)}
      onClose={onClose}
      onClick={onBackdropClick}
      aria-label={preview ? `${preview.entry.name} 미리보기` : "미리보기"}
      className="m-auto w-fit max-w-[calc(100%-32px)] rounded-xl border border-slate-200 bg-white p-0 text-slate-800 shadow-2xl backdrop:bg-slate-900/60"
    >
      {preview && (
        <div className="flex flex-col">
          <div className="flex items-center gap-2 border-b border-slate-200 px-3 py-2">
            <FileTypeIcon kind={preview.entry.kind} className="h-4 w-4" />
            <p className="min-w-0 flex-1 truncate text-sm font-medium whitespace-pre" title={preview.entry.name}>
              {preview.entry.name}
            </p>
            <span className="shrink-0 text-xs whitespace-nowrap text-slate-400">
              {formatSize(preview.entry.size)} · {preview.entry.modifiedAt}
            </span>
            <button type="button" className={iconBtn} onClick={() => onDownload(preview.entry)} title="다운로드" aria-label="다운로드">
              <DownloadIcon />
            </button>
            <button type="button" className={iconBtn} onClick={() => ref.current?.close()} title="닫기" aria-label="닫기">
              <CloseIcon />
            </button>
          </div>
          <div className="relative flex min-h-48 min-w-72 items-center justify-center bg-slate-100 p-2">
            <img
              src={preview.full ?? preview.thumb}
              alt={preview.entry.name}
              className={`max-h-[calc(100vh-140px)] max-w-full rounded object-contain ${preview.full ? "" : "h-64 blur-[1px]"}`}
            />
            {!preview.full && (
              <span className="absolute bottom-3 rounded-full bg-slate-900/70 px-3 py-1 text-xs text-white">
                {preview.failed ? "큰 미리보기를 만들 수 없습니다" : "불러오는 중…"}
              </span>
            )}
          </div>
        </div>
      )}
    </dialog>
  );
}

function TransferBanner({ job, onCancel, onDismiss }: { job: TransferProgress; onCancel: () => void; onDismiss: () => void }) {
  const verb = job.kind === "upload" ? "업로드" : "다운로드";
  const pct = job.done && !job.cancelled ? 100 : job.percent;
  const filePct = !job.done && job.fileCount > 1 && job.filePercent !== null ? ` (${job.filePercent}%)` : "";
  const skipped = job.skippedCount > 0 ? ` · ${job.skippedCount}건 건너뜀` : "";
  const status = !job.done
    ? job.fileCount > 1
      ? `${verb} 중 ${Math.min(job.fileIndex + 1, job.fileCount)}/${job.fileCount} · ${job.currentFile ?? ""}${filePct}`
      : `${verb} 중 · ${job.currentFile ?? ""}`
    : job.cancelled
      ? `${verb} 취소됨 (${job.fileIndex}/${job.fileCount}개 완료)`
      : job.error
        ? `${verb} 완료 · ${job.error}${skipped}`
        : `${verb} 완료 (${job.fileCount}개)${skipped}`;
  return (
    <div className="flex items-center gap-3 px-4 py-2 text-xs">
      <div className="min-w-0 flex-1">
        <div className="flex items-center justify-between gap-2">
          {/* 실패 안내는 남은 파일의 위치와 이름을 담으므로 자르지 않고 줄을 바꾼다. */}
          <p className={`min-w-0 ${job.error ? "wrap-anywhere text-amber-800" : "truncate text-slate-700"}`} title={status}>
            {status}
          </p>
          {!job.done && <span className="shrink-0 font-medium text-indigo-700 tabular-nums">{pct}%</span>}
        </div>
        <div className="mt-1 h-1.5 overflow-hidden rounded-full bg-slate-200">
          <div
            className={`h-full rounded-full transition-[width] duration-150 ${job.cancelled ? "bg-slate-400" : job.error ? "bg-amber-500" : "bg-indigo-600"}`}
            style={{ width: `${pct}%` }}
          />
        </div>
      </div>
      {job.done ? (
        <button type="button" onClick={onDismiss} className={linkBtn}>
          닫기
        </button>
      ) : (
        <button type="button" onClick={onCancel} className="rounded-md bg-rose-600 px-2.5 py-1 font-medium text-white hover:bg-rose-700">
          취소
        </button>
      )}
    </div>
  );
}

export function FilesTab({ devices, active, notify }: Props) {
  const online = devices.filter((d) => d.state === "device");
  const [serial, setSerial] = useState("");
  const device = online.find((d) => d.serial === serial || d.aliasSerials.includes(serial)) ?? online[0];
  const deviceSerial = device?.serial;

  const [path, setPath] = useState("/sdcard/Download");
  /** 목록은 읽어 온 기기 시리얼과 함께 둔다. 현재 기기와 다르면 표시 · 조작하지 않는다. */
  const [listing, setListing] = useState<{ serial: string; entries: FileEntry[] }>({ serial: "", entries: [] });
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [jobs, setJobs] = useState<Record<string, TransferProgress>>({});
  const [dialogState, setDialog] = useState<Dialog | null>(null);
  const [nameInput, setNameInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [dragOver, setDragOver] = useState(false);
  const [thumbs, setThumbs] = useState<Record<string, string | null>>({});
  const [previewState, setPreview] = useState<Preview | null>(null);
  const entries = listing.serial === deviceSerial ? listing.entries : [];
  const dialog = dialogState?.serial === deviceSerial ? dialogState : null;
  const preview = previewState?.serial === deviceSerial ? previewState : null;

  const requestId = useRef(0);
  const pathRef = useRef(path);
  const activeRef = useRef(active);
  const dropRef = useRef<HTMLDivElement>(null);
  const uploadRef = useRef<(paths: string[]) => void>(() => {});
  const reloadRef = useRef<() => void>(() => {});
  const pumpRef = useRef<() => void>(() => {});
  /** 미리보기 요청 번호. 늦게 도착한 이전 요청 응답은 버린다. */
  const previewRequest = useRef(0);
  /** 썸네일 대기열: 세대(폴더 · 기기 바뀔 때 증가) · 대기 · 요청 중 · 요청 완료 키. */
  const thumbQueue = useRef({ gen: 0, pending: [] as FileEntry[], inflight: 0, started: new Set<string>() });

  const load = useCallback(
    (target: string) => {
      if (!deviceSerial) return;
      const id = ++requestId.current;
      // 새 목록 행이 등록되기 전에 썸네일 대기열을 비운다(요청 중 응답은 세대 불일치로 무시).
      // 실패(null) 결과는 지워 폴더 이동 · 새로고침 시 다시 시도한다.
      const q = thumbQueue.current;
      q.gen += 1;
      q.pending = [];
      q.started.clear();
      setThumbs((prev) => Object.fromEntries(Object.entries(prev).filter(([, v]) => v !== null)));
      setLoading(true);
      api
        .fsList(deviceSerial, target)
        .then(
          (list) => {
            if (id !== requestId.current) return;
            setListing({ serial: deviceSerial, entries: list });
            setError(null);
          },
          (e) => {
            if (id !== requestId.current) return;
            setListing({ serial: deviceSerial, entries: [] });
            setError(errorText(e));
          },
        )
        .finally(() => {
          if (id !== requestId.current) return;
          setPath(target);
          setSelected(new Set());
          setLoading(false);
        });
    },
    [deviceSerial],
  );

  useEffect(() => {
    pathRef.current = path;
  }, [path]);

  // 기기가 바뀌면 이전 기기의 모달 · 미리보기 · 목록 · 선택 · 썸네일 대기열을 버린다.
  // 렌더 단계에서도 시리얼 대조로 숨기므로, 이 정리 전 프레임에도 이전 기기 행은 보이지 않는다.
  useEffect(() => {
    requestId.current += 1;
    previewRequest.current += 1;
    const q = thumbQueue.current;
    q.gen += 1;
    q.pending = [];
    q.started.clear();
    setDialog(null);
    setPreview(null);
    setListing({ serial: "", entries: [] });
    setSelected(new Set());
    setError(null);
    setLoading(false);
  }, [deviceSerial]);

  useEffect(() => {
    activeRef.current = active;
    if (active && deviceSerial) load(pathRef.current);
  }, [active, deviceSerial, load]);

  const pumpThumbs = useCallback(() => {
    const q = thumbQueue.current;
    if (!deviceSerial) return;
    while (q.inflight < THUMB_CONCURRENCY && q.pending.length > 0) {
      const entry = q.pending.shift()!;
      const key = thumbKey(deviceSerial, entry);
      const gen = q.gen;
      q.inflight += 1;
      q.started.add(key);
      api
        .fsThumbnail(deviceSerial, entry, 96)
        .catch(() => null)
        .then((src) => {
          q.inflight -= 1;
          if (gen === q.gen) setThumbs((prev) => ({ ...prev, [key]: src }));
          // 응답 사이에 기기가 바뀌었을 수 있으므로 최신 시리얼의 pumpThumbs를 부른다.
          pumpRef.current();
        });
    }
  }, [deviceSerial]);

  useEffect(() => {
    pumpRef.current = pumpThumbs;
  }, [pumpThumbs]);

  const requestThumb = useCallback(
    (entry: FileEntry) => {
      const q = thumbQueue.current;
      if (!deviceSerial || q.started.has(thumbKey(deviceSerial, entry)) || q.pending.some((p) => p.path === entry.path)) return;
      q.pending.push(entry);
      pumpThumbs();
    },
    [deviceSerial, pumpThumbs],
  );

  const dropThumb = useCallback((entry: FileEntry) => {
    const q = thumbQueue.current;
    q.pending = q.pending.filter((p) => p.path !== entry.path);
  }, []);

  const openPreview = useCallback(
    (entry: FileEntry, thumb: string) => {
      if (!deviceSerial) return;
      const id = ++previewRequest.current;
      setPreview({ serial: deviceSerial, entry, thumb, full: null, failed: false });
      api
        .fsThumbnail(deviceSerial, entry, 1280)
        .catch(() => null)
        .then((full) =>
          setPreview((cur) => (cur && id === previewRequest.current ? { ...cur, full, failed: full === null } : cur)),
        );
    },
    [deviceSerial],
  );

  const runUpload = useCallback(
    (targetSerial: string, localPaths: string[], remoteDir: string, policy: ConflictPolicy) => {
      api.fsUpload(targetSerial, localPaths, remoteDir, policy).catch((e) => notify(errorText(e)));
    },
    [notify],
  );

  const startUpload = useCallback(
    (localPaths: string[]) => {
      if (!deviceSerial || localPaths.length === 0) return;
      const existingLower = new Set(entries.map((e) => e.name.toLowerCase()));
      const conflicts = localPaths.map(localBaseName).filter((name) => existingLower.has(name.toLowerCase()));
      if (conflicts.length > 0) {
        setDialog({ kind: "conflict", serial: deviceSerial, dir: pathRef.current, localPaths, conflicts });
        return;
      }
      runUpload(deviceSerial, localPaths, pathRef.current, "rename");
    },
    [deviceSerial, entries, runUpload],
  );

  useEffect(() => {
    uploadRef.current = startUpload;
    reloadRef.current = () => load(pathRef.current);
  }, [startUpload, load]);

  useEffect(() => {
    const unlisten = events.onFsProgress((p) => {
      setJobs((prev) => ({ ...prev, [p.jobId]: p }));
      if (!p.done) return;
      if (p.kind === "upload" && activeRef.current) reloadRef.current();
      // 실패 항목이 있으면 사용자가 닫을 때까지 남기고, 그 외는 잠시 뒤 정리한다.
      if (!p.error) {
        window.setTimeout(() => setJobs(({ [p.jobId]: _, ...rest }) => rest), 4000);
      }
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  useEffect(() => {
    const unlisten = getCurrentWebview().onDragDropEvent((e) => {
      if (!activeRef.current) return;
      const p = e.payload;
      if (p.type === "leave") {
        setDragOver(false);
        return;
      }
      const rect = dropRef.current?.getBoundingClientRect();
      const ratio = window.devicePixelRatio || 1;
      const inside =
        rect !== undefined &&
        p.position.x / ratio >= rect.left &&
        p.position.x / ratio <= rect.right &&
        p.position.y / ratio >= rect.top &&
        p.position.y / ratio <= rect.bottom;
      if (p.type === "drop") {
        setDragOver(false);
        if (inside) uploadRef.current(p.paths);
      } else {
        setDragOver(inside);
      }
    });
    return () => {
      unlisten.then((f) => f());
    };
  }, []);

  const pickUpload = () => {
    openDialog({ multiple: true, title: "폰으로 보낼 PC 파일 선택" })
      .then((picked) => picked && uploadRef.current(picked))
      .catch((e) => notify(errorText(e)));
  };

  const download = (remotePaths: string[]) => {
    if (!deviceSerial || remotePaths.length === 0) return;
    openDialog({ directory: true, title: "PC 저장 폴더 선택" })
      .then((dir) => (dir ? api.fsDownload(deviceSerial, remotePaths, dir) : null))
      .catch((e) => notify(errorText(e)));
  };

  const openNameDialog = (next: Dialog, initial: string) => {
    setNameInput(initial);
    setDialog(next);
  };

  const closeDialog = () => {
    if (!busy) setDialog(null);
  };

  const runDialog = (action: () => Promise<unknown>, done: string) => {
    setBusy(true);
    action()
      .then(() => {
        notify(done);
        setDialog(null);
        load(pathRef.current);
      })
      .catch((e) => notify(errorText(e)))
      .finally(() => setBusy(false));
  };

  const submitName = (e: FormEvent) => {
    e.preventDefault();
    if (!dialog || busy) return;
    const name = nameInput.trim();
    if (dialog.kind === "mkdir") runDialog(() => api.fsMkdir(dialog.serial, dialog.dir, name), `폴더를 만들었습니다: ${name}`);
    if (dialog.kind === "rename") runDialog(() => api.fsRename(dialog.serial, dialog.entry.path, name), `이름을 바꾸었습니다: ${name}`);
  };

  const toggle = (p: string) =>
    setSelected((prev) => {
      const next = new Set(prev);
      if (!next.delete(p)) next.add(p);
      return next;
    });

  const allSelected = entries.length > 0 && entries.every((e) => selected.has(e.path));
  const selectedPaths = entries.filter((e) => selected.has(e.path)).map((e) => e.path);
  // 닫지 않은 안내가 쌓여 스크롤이 생겨도 최근 전송이 보이도록 위에 둔다.
  const jobList = Object.values(jobs).reverse();
  const transfers = jobList.length > 0 && (
    <div className="max-h-1/2 shrink-0 divide-y divide-slate-100 overflow-y-auto border-t border-slate-200 bg-white">
      {jobList.map((job) => (
        <TransferBanner
          key={job.jobId}
          job={job}
          onCancel={() => api.fsCancelTransfer(job.jobId).catch((e) => notify(errorText(e)))}
          onDismiss={() => setJobs(({ [job.jobId]: _, ...rest }) => rest)}
        />
      ))}
    </div>
  );

  // 연결이 끊겨 전송이 실패하면 기기도 함께 사라지므로 전송 안내는 기기가 없어도 보여준다.
  if (!device) {
    return (
      <div className="flex h-full flex-col">
        <div className="flex min-h-0 flex-1 flex-col items-center justify-center px-6 text-center">
          <FolderIcon className="h-10 w-10 text-slate-400" />
          <p className="mt-3 text-sm font-medium text-slate-700">연결된 기기가 없습니다</p>
          <p className="mt-1 text-xs text-slate-500">USB 또는 무선으로 폰을 연결하면 폰 저장소(/sdcard)를 열 수 있습니다</p>
        </div>
        {transfers}
      </div>
    );
  }

  const nameDialogOpen = dialog?.kind === "mkdir" || dialog?.kind === "rename";
  const nameFooter: ReactNode = (
    <>
      <button type="button" onClick={closeDialog} disabled={busy} className={btn}>
        취소
      </button>
      <button
        type="submit"
        form="miru-name-form"
        disabled={busy || nameInput.trim() === ""}
        className="rounded-lg bg-indigo-600 px-4 py-2 text-sm font-medium text-white hover:bg-indigo-700 disabled:opacity-50"
      >
        {dialog?.kind === "rename" ? "이름 변경" : "만들기"}
      </button>
    </>
  );

  return (
    <div className="flex h-full min-h-0">
      <aside className="w-40 shrink-0 border-r border-slate-200 bg-white px-2 py-3">
        <p className="px-2 pb-1 text-[11px] font-semibold tracking-wide text-slate-400">즐겨찾기</p>
        <ul className="space-y-0.5">
          {FAVORITES.map((f) => (
            <li key={f.path}>
              <button
                type="button"
                onClick={() => load(f.path)}
                className={`w-full truncate rounded-md px-2 py-1.5 text-left text-sm ${
                  path === f.path ? "bg-indigo-50 font-medium text-indigo-700" : "text-slate-600 hover:bg-slate-100"
                }`}
              >
                {f.label}
              </button>
            </li>
          ))}
        </ul>
      </aside>

      <div ref={dropRef} className="relative flex min-w-0 flex-1 flex-col">
        <div className="space-y-2 border-b border-slate-200 bg-white px-4 py-2.5">
          <div className="flex items-center gap-2">
            {online.length > 1 ? (
              <select
                value={device.serial}
                onChange={(e) => setSerial(e.target.value)}
                className="max-w-48 rounded-lg border border-slate-300 bg-white px-2 py-1 text-xs text-slate-700"
                aria-label="대상 기기"
              >
                {online.map((d) => (
                  <option key={d.serial} value={d.serial}>
                    {deviceLabel(d)} ({d.connection === "usb" ? "USB" : "Wi-Fi"})
                  </option>
                ))}
              </select>
            ) : (
              <span className="rounded-md bg-slate-100 px-2 py-1 text-xs font-medium text-slate-600">{deviceLabel(device)}</span>
            )}
            <nav className="flex min-w-0 flex-1 items-center overflow-x-auto text-sm" aria-label="현재 경로">
              {crumbs(path).map((c, i, all) => (
                <span key={c.path} className="flex shrink-0 items-center">
                  {i > 0 && <span className="px-0.5 text-slate-300">/</span>}
                  <button
                    type="button"
                    onClick={() => load(c.path)}
                    className={`rounded px-1 py-0.5 ${i === all.length - 1 ? "font-semibold text-slate-800" : "text-slate-500 hover:bg-slate-100"}`}
                  >
                    {c.label}
                  </button>
                </span>
              ))}
            </nav>
          </div>
          <div className="flex flex-wrap items-center gap-1.5">
            <button type="button" className={btn} disabled={path === ROOT || loading} onClick={() => load(parentPath(path))}>
              <ArrowUpIcon className="h-3.5 w-3.5" /> 상위 폴더
            </button>
            <button type="button" className={btn} disabled={loading} onClick={() => load(path)}>
              <RefreshIcon className="h-3.5 w-3.5" /> 새로고침
            </button>
            <button
              type="button"
              className={btn}
              disabled={loading}
              onClick={() => openNameDialog({ kind: "mkdir", serial: device.serial, dir: path }, "새 폴더")}
            >
              <FolderPlusIcon className="h-3.5 w-3.5" /> 새 폴더
            </button>
            <button type="button" className={btn} onClick={pickUpload}>
              <UploadIcon className="h-3.5 w-3.5" /> PC 파일 업로드
            </button>
            {selectedPaths.length > 0 && (
              <span className="ml-auto flex items-center gap-1.5 text-xs text-slate-500">
                {selectedPaths.length}개 선택
                <button type="button" className={btn} disabled={loading} onClick={() => download(selectedPaths)}>
                  다운로드
                </button>
                <button
                  type="button"
                  className={`${btn} border-rose-300 text-rose-700 hover:bg-rose-50`}
                  disabled={loading}
                  onClick={() => setDialog({ kind: "delete", serial: device.serial, paths: selectedPaths })}
                >
                  삭제
                </button>
              </span>
            )}
          </div>
        </div>

        <div className="min-h-0 flex-1 overflow-y-auto">
          {error ? (
            <p className="m-4 rounded-lg bg-rose-50 px-3 py-2 text-xs text-rose-700">{error}</p>
          ) : entries.length === 0 ? (
            <p className="px-4 py-10 text-center text-xs text-slate-400">
              {loading ? "불러오는 중…" : "빈 폴더입니다 · PC 파일을 이 영역에 끌어다 놓으면 업로드합니다"}
            </p>
          ) : (
            <table className="w-full table-fixed text-sm break-keep">
              <thead className="sticky top-0 bg-slate-50 text-left text-xs text-slate-500">
                <tr className="border-b border-slate-200">
                  <th className="w-10 px-3 py-2">
                    <input
                      type="checkbox"
                      aria-label="전체 선택"
                      checked={allSelected}
                      onChange={() => setSelected(allSelected ? new Set() : new Set(entries.map((e) => e.path)))}
                    />
                  </th>
                  <th className="px-2 py-2 font-medium whitespace-nowrap">이름</th>
                  <th className="w-24 px-2 py-2 text-right font-medium whitespace-nowrap">크기</th>
                  <th className="w-36 px-2 py-2 font-medium whitespace-nowrap">수정일</th>
                  <th className="w-28 px-2 py-2 text-center font-medium whitespace-nowrap">작업</th>
                </tr>
              </thead>
              <tbody className={loading ? "opacity-60" : undefined}>
                {entries.map((e) => {
                  const icon = (
                    <EntryIcon
                      entry={e}
                      src={thumbs[thumbKey(device.serial, e)]}
                      onVisible={requestThumb}
                      onHidden={dropThumb}
                      onOpen={openPreview}
                    />
                  );
                  return (
                    <tr key={e.path} className="border-b border-slate-100 hover:bg-white">
                      <td className="px-3 py-1">
                        <input type="checkbox" aria-label={`${e.name} 선택`} checked={selected.has(e.path)} onChange={() => toggle(e.path)} />
                      </td>
                      <td className="px-2 py-1">
                        <div className="flex min-w-0 items-center gap-2" title={e.name}>
                          {icon}
                          {e.isDir ? (
                            <button
                              type="button"
                              disabled={loading}
                              onClick={() => load(e.path)}
                              className="min-w-0 flex-1 truncate text-left whitespace-pre text-slate-800 hover:text-indigo-700"
                            >
                              {e.name}
                            </button>
                          ) : (
                            <span className="min-w-0 flex-1 truncate whitespace-pre text-slate-700">{e.name}</span>
                          )}
                        </div>
                      </td>
                      <td className="px-2 py-1 text-right text-xs whitespace-nowrap text-slate-500 tabular-nums">
                        {e.isDir ? "—" : formatSize(e.size)}
                      </td>
                      <td className="px-2 py-1 text-xs whitespace-nowrap text-slate-500 tabular-nums">{e.modifiedAt}</td>
                      <td className="px-2 py-1">
                        <div className="flex items-center justify-center gap-0.5">
                          <button
                            type="button"
                            className={iconBtn}
                            disabled={loading}
                            onClick={() => download([e.path])}
                            title="다운로드"
                            aria-label={`${e.name} 다운로드`}
                          >
                            <DownloadIcon />
                          </button>
                          <button
                            type="button"
                            className={iconBtn}
                            disabled={loading}
                            onClick={() => openNameDialog({ kind: "rename", serial: device.serial, entry: e }, e.name)}
                            title="이름 변경"
                            aria-label={`${e.name} 이름 변경`}
                          >
                            <PencilIcon />
                          </button>
                          <button
                            type="button"
                            className={dangerIconBtn}
                            disabled={loading}
                            onClick={() => setDialog({ kind: "delete", serial: device.serial, paths: [e.path] })}
                            title="삭제"
                            aria-label={`${e.name} 삭제`}
                          >
                            <TrashIcon />
                          </button>
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          )}
        </div>

        {transfers}

        {dragOver && (
          <div className="pointer-events-none absolute inset-2 flex items-center justify-center rounded-xl border-2 border-dashed border-indigo-400 bg-indigo-50/80 text-sm font-medium text-indigo-700">
            여기에 놓으면 {path}로 업로드합니다
          </div>
        )}
      </div>

      <PreviewDialog preview={preview} onClose={() => setPreview(null)} onDownload={(e) => download([e.path])} />

      <Modal
        open={dialog?.kind === "delete"}
        title="삭제 확인"
        onClose={closeDialog}
        preventClose={busy}
        footer={
          <>
            <button type="button" onClick={closeDialog} disabled={busy} className={btn}>
              취소
            </button>
            <button
              type="button"
              disabled={busy}
              onClick={() =>
                dialog?.kind === "delete" &&
                runDialog(() => api.fsDelete(dialog.serial, dialog.paths), `${dialog.paths.length}개 항목을 삭제했습니다`)
              }
              className="rounded-lg bg-rose-600 px-4 py-2 text-sm font-medium text-white hover:bg-rose-700 disabled:opacity-50"
            >
              {busy ? "삭제 중…" : `${dialog?.kind === "delete" ? dialog.paths.length : 0}개 삭제`}
            </button>
          </>
        }
      >
        {dialog?.kind === "delete" && (
          <>
            <p>
              {deviceLabel(device)}에서 아래 <b className="font-semibold text-slate-800">{dialog.paths.length}개</b> 항목을 삭제합니다.
              폴더는 안의 파일까지 모두 지워지며 되돌릴 수 없습니다.
            </p>
            <ul className="mt-2 max-h-40 overflow-y-auto rounded-lg bg-slate-50 px-3 py-2 font-mono text-xs text-slate-700">
              {dialog.paths.slice(0, 20).map((p) => (
                <li key={p} className="truncate whitespace-pre" title={p}>
                  {p}
                </li>
              ))}
              {dialog.paths.length > 20 && <li className="text-slate-400">외 {dialog.paths.length - 20}개</li>}
            </ul>
          </>
        )}
      </Modal>

      <Modal open={nameDialogOpen} title={dialog?.kind === "rename" ? "이름 변경" : "새 폴더"} onClose={closeDialog} preventClose={busy} footer={nameFooter}>
        {nameDialogOpen && (
          <form id="miru-name-form" onSubmit={submitName}>
            <input
              autoFocus
              value={nameInput}
              onChange={(e) => setNameInput(e.target.value)}
              onFocus={(e) => e.target.select()}
              className="w-full rounded-lg border border-slate-300 px-3 py-2 text-sm text-slate-800 select-text focus:border-indigo-500 focus:outline-none"
              aria-label="이름"
            />
            <p className="mt-1.5 text-xs text-slate-400">{dialog?.kind === "rename" ? dialog.entry.path : `${dialog?.kind === "mkdir" ? dialog.dir : path}/`} · '/' 사용 불가</p>
          </form>
        )}
      </Modal>

      <Modal
        open={dialog?.kind === "conflict"}
        title="같은 이름의 파일이 있습니다"
        onClose={closeDialog}
        footer={
          <button type="button" onClick={closeDialog} className={btn}>
            취소
          </button>
        }
      >
        {dialog?.kind === "conflict" && (
          <>
            <p>
              <span className="font-mono text-xs text-slate-700">{dialog.dir}</span>에 이름이 겹치는 파일{" "}
              <b className="font-semibold text-slate-800">{dialog.conflicts.length}개</b>가 있습니다. 처리 방법을 선택하세요.
            </p>
            <ul className="mt-2 max-h-28 overflow-y-auto rounded-lg bg-slate-50 px-3 py-2 font-mono text-xs text-slate-700">
              {dialog.conflicts.slice(0, 10).map((name, idx) => (
                <li key={`${name}-${idx}`} className="truncate whitespace-pre" title={name}>
                  {name}
                </li>
              ))}
              {dialog.conflicts.length > 10 && <li className="text-slate-400">외 {dialog.conflicts.length - 10}개</li>}
            </ul>
            <div className="mt-3 space-y-2">
              <button
                type="button"
                autoFocus
                onClick={() => {
                  const current = dialog;
                  setDialog(null);
                  runUpload(current.serial, current.localPaths, current.dir, "rename");
                }}
                className="w-full rounded-lg border border-indigo-300 bg-indigo-50/70 px-3 py-2 text-left transition-colors hover:bg-indigo-100/80 focus-visible:outline-2 focus-visible:outline-indigo-500"
              >
                <div className="flex items-center gap-2 text-sm font-semibold text-indigo-800">
                  새 이름으로 저장
                  <span className="rounded-full bg-indigo-600 px-1.5 py-0.5 text-[10px] font-medium text-white">권장</span>
                </div>
                <p className="mt-0.5 text-xs text-indigo-700/80">이름 (1).확장자 형태로 기존 파일을 보존하며 업로드합니다</p>
              </button>
              <button
                type="button"
                onClick={() => {
                  const current = dialog;
                  setDialog(null);
                  runUpload(current.serial, current.localPaths, current.dir, "overwrite");
                }}
                className="w-full rounded-lg border border-slate-200 bg-white px-3 py-2 text-left transition-colors hover:border-amber-300 hover:bg-amber-50/60"
              >
                <div className="text-sm font-medium text-slate-800">덮어쓰기</div>
                <p className="mt-0.5 text-xs text-slate-500">폰에 있는 같은 이름의 파일을 새 파일로 교체합니다</p>
              </button>
              <button
                type="button"
                onClick={() => {
                  const current = dialog;
                  setDialog(null);
                  runUpload(current.serial, current.localPaths, current.dir, "skip");
                }}
                className="w-full rounded-lg border border-slate-200 bg-white px-3 py-2 text-left transition-colors hover:bg-slate-50"
              >
                <div className="text-sm font-medium text-slate-800">건너뛰기</div>
                <p className="mt-0.5 text-xs text-slate-500">겹치는 파일은 제외하고 나머지 파일만 업로드합니다</p>
              </button>
            </div>
          </>
        )}
      </Modal>
    </div>
  );
}
