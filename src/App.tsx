/**
 * @file App.tsx
 * @brief 3탭 메인 화면 · 백엔드 상태 구독(기기 · 미러링 · 감시 상태 · 트레이 안내) · 설정 저장
 */
import { useCallback, useEffect, useRef, useState } from "react";
import {
  api,
  errorText,
  events,
  type AppConfig,
  type DeviceInfo,
  type ImeStatus,
  type MirrorStatus,
  type TrackerStatus,
} from "./lib/api";
import { DevicesTab } from "./tabs/DevicesTab";
import { FilesTab } from "./tabs/FilesTab";
import { SettingsTab } from "./tabs/SettingsTab";

const TABS = [
  { id: "devices", label: "기기" },
  { id: "files", label: "파일 탐색기" },
  { id: "settings", label: "설정" },
] as const;

type TabId = (typeof TABS)[number]["id"];

export default function App() {
  const [tab, setTab] = useState<TabId>("devices");
  const [devices, setDevices] = useState<DeviceInfo[]>([]);
  const [mirrors, setMirrors] = useState<Record<string, MirrorStatus>>({});
  const [tracker, setTracker] = useState<TrackerStatus>({ state: "connecting", attempt: 0, maxAttempts: 5, message: null });
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [ime, setIme] = useState<ImeStatus>({ state: "standby", message: null, keyRemap: false });
  const [toast, setToast] = useState<string | null>(null);
  const configRef = useRef<AppConfig | null>(null);
  /** 마지막으로 저장에 성공한 설정. 저장 실패 시 이 값으로 되돌린다. */
  const savedRef = useRef<AppConfig | null>(null);
  /** 저장 요청을 순서대로 보내 늦게 도착한 이전 요청이 최신 설정을 덮어쓰지 않게 한다. */
  const saveChain = useRef<Promise<unknown>>(Promise.resolve());
  const toastTimer = useRef<number | undefined>(undefined);

  const notify = useCallback((message: string) => {
    setToast(message);
    window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), 5000);
  }, []);

  useEffect(() => {
    // 리스너를 먼저 붙이고 현재 상태를 조회해 초기 이벤트 유실을 막는다.
    const subscriptions = [
      events.onDevicesChanged(setDevices),
      events.onTrackerStatus(setTracker),
      events.onMirrorStatus((s) => setMirrors((prev) => ({ ...prev, [s.serial]: s }))),
      events.onImeStatus(setIme),
      // 트레이 메뉴 동작 실패 등 백엔드가 직접 띄우는 안내
      events.onAppNotice(notify),
      // 최근 무선 기기는 백엔드가 갱신한다. 화면 사본만 맞춘다(save_config는 이 값을 쓰지 않음).
      events.onRecentWireless((list) => {
        if (configRef.current) configRef.current = { ...configRef.current, recentWirelessDevices: list };
        setConfig((prev) => (prev ? { ...prev, recentWirelessDevices: list } : prev));
      }),
    ];
    Promise.all(subscriptions)
      .then(() =>
        Promise.all([api.listDevices(), api.getTrackerStatus(), api.listMirrors(), api.getConfig(), api.getImeStatus()] as const),
      )
      .then(([deviceList, trackerStatus, mirrorList, loaded, imeStatus]) => {
        setDevices(deviceList);
        setTracker(trackerStatus);
        setMirrors((prev) => ({ ...prev, ...Object.fromEntries(mirrorList.map((m) => [m.serial, m])) }));
        setIme(imeStatus);
        configRef.current = loaded;
        savedRef.current = loaded;
        setConfig(loaded);
      })
      .catch((e) => notify(errorText(e)));
    return () => {
      subscriptions.forEach((p) => p.then((unlisten) => unlisten()));
    };
  }, [notify]);

  const updateConfig = useCallback(
    (patch: Partial<AppConfig>) => {
      const prev = configRef.current;
      if (!prev) return;
      const next = { ...prev, ...patch };
      configRef.current = next;
      setConfig(next);
      saveChain.current = saveChain.current
        .then(() => api.saveConfig(next))
        .then(
          (saved) => {
            savedRef.current = saved;
          },
          (e) => {
            // 뒤이어 요청한 변경이 없을 때만 저장된 값으로 되돌린다.
            if (configRef.current === next && savedRef.current) {
              configRef.current = savedRef.current;
              setConfig(savedRef.current);
            }
            notify(`설정 저장 실패: ${errorText(e)}`);
          },
        );
    },
    [notify],
  );

  return (
    <div className="flex h-screen flex-col bg-slate-50 text-slate-800">
      <header className="flex items-center gap-6 border-b border-slate-200 bg-white px-5">
        <span className="py-3 text-base font-bold tracking-tight text-indigo-700">Miru</span>
        <nav className="flex gap-1" role="tablist">
          {TABS.map((t) => (
            <button
              key={t.id}
              type="button"
              role="tab"
              aria-selected={tab === t.id}
              onClick={() => setTab(t.id)}
              className={`border-b-2 px-3 py-3 text-sm font-medium transition-colors ${
                tab === t.id ? "border-indigo-600 text-indigo-700" : "border-transparent text-slate-500 hover:text-slate-800"
              }`}
            >
              {t.label}
            </button>
          ))}
        </nav>
      </header>

      <main className="min-h-0 flex-1">
        {config === null ? (
          <div className="flex h-full items-center justify-center text-sm text-slate-500">불러오는 중…</div>
        ) : (
          <>
            {tab === "devices" && (
              <DevicesTab devices={devices} mirrors={mirrors} config={config} tracker={tracker} onConfigChange={updateConfig} notify={notify} />
            )}
            {/* 전송 진행 상태를 유지하도록 파일 탐색기는 탭 전환 시에도 마운트 유지 */}
            <div className={tab === "files" ? "h-full" : "hidden"}>
              <FilesTab devices={devices} active={tab === "files"} notify={notify} />
            </div>
            {tab === "settings" && (
              <SettingsTab devices={devices} config={config} ime={ime} onConfigChange={updateConfig} notify={notify} />
            )}
          </>
        )}
      </main>

      {toast && (
        <div
          role="status"
          className="fixed bottom-16 left-1/2 max-w-[calc(100%-32px)] -translate-x-1/2 rounded-lg bg-slate-900 px-4 py-2.5 text-sm text-white shadow-lg"
        >
          {toast}
        </div>
      )}
    </div>
  );
}
