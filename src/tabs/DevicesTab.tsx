/**
 * @file tabs/DevicesTab.tsx
 * @brief 기기 탭: 연결 기기 카드 · 미러링 제어 · 무선 연결 해제 · 최근 무선 기기 재연결 · 하단 퀵 바(오디오 전달 · 항상 위)
 */
import { useState } from "react";
import { QrPairingModal } from "../components/QrPairingModal";
import { PhoneIcon, QrIcon, UsbIcon, WifiIcon } from "../components/Icons";
import { Toggle } from "../components/Toggle";
import {
  api,
  deviceLabel,
  errorText,
  qualitySummary,
  type AppConfig,
  type DeviceInfo,
  type MirrorStatus,
  type RecentWirelessDevice,
  type TrackerStatus,
} from "../lib/api";

type Props = {
  devices: DeviceInfo[];
  mirrors: Record<string, MirrorStatus>;
  config: AppConfig;
  tracker: TrackerStatus;
  onConfigChange: (patch: Partial<AppConfig>) => void;
  notify: (message: string) => void;
};

const STATE_TEXT: Record<string, string> = {
  unauthorized: "USB 디버깅 승인 대기 · 폰 화면의 허용 팝업을 확인하세요",
  authorizing: "인증 중",
  offline: "오프라인 · 케이블 또는 무선 연결을 확인하세요",
  connecting: "연결 중",
};

function ConnectionBadge({ kind }: { kind: DeviceInfo["connection"] }) {
  return kind === "usb" ? (
    <span className="inline-flex items-center gap-1 rounded-full bg-emerald-50 px-2 py-0.5 text-xs font-medium text-emerald-700 ring-1 ring-emerald-200">
      <UsbIcon /> USB
    </span>
  ) : (
    <span className="inline-flex items-center gap-1 rounded-full bg-sky-50 px-2 py-0.5 text-xs font-medium text-sky-700 ring-1 ring-sky-200">
      <WifiIcon /> Wi-Fi
    </span>
  );
}

function DeviceCard({ device, mirror, notify }: { device: DeviceInfo; mirror?: MirrorStatus; notify: (m: string) => void }) {
  const [busy, setBusy] = useState(false);
  const active = mirror?.state === "starting" || mirror?.state === "running";
  const ready = device.state === "device";

  const run = (action: () => Promise<unknown>) => {
    setBusy(true);
    action()
      .catch((e) => notify(errorText(e)))
      .finally(() => setBusy(false));
  };

  const buttonBase = "rounded-lg px-3.5 py-2 text-sm font-medium transition-colors disabled:cursor-not-allowed disabled:opacity-50";

  return (
    <li
      className={`rounded-xl border bg-white p-4 shadow-sm ${active ? "border-indigo-300 ring-1 ring-indigo-200" : "border-slate-200"}`}
    >
      <div className="flex items-center gap-3">
        <div className={`rounded-lg p-2 ${active ? "bg-indigo-50 text-indigo-600" : "bg-slate-100 text-slate-500"}`}>
          <PhoneIcon />
        </div>
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <span className="truncate font-semibold text-slate-800">{deviceLabel(device)}</span>
            <ConnectionBadge kind={device.connection} />
            {active && (
              <span className="inline-flex items-center gap-1.5 rounded-full bg-indigo-600 px-2 py-0.5 text-xs font-medium text-white">
                <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-white" />
                {mirror?.state === "starting" ? "시작 중" : "미러링 중"}
              </span>
            )}
          </div>
          <p className="mt-0.5 truncate text-xs text-slate-400" title={device.serial}>
            {ready ? device.serial : (STATE_TEXT[device.state] ?? `상태: ${device.state}`)}
          </p>
        </div>
        <div className="flex shrink-0 gap-2">
          {active && mirror ? (
            <>
              <button
                type="button"
                disabled={busy}
                onClick={() => run(() => api.setPhoneScreen(device.serial, !mirror.screenOn))}
                className={`${buttonBase} border border-slate-300 bg-white text-slate-700 hover:bg-slate-50`}
              >
                {mirror.screenOn ? "폰 화면 끄기" : "폰 화면 켜기"}
              </button>
              <button
                type="button"
                disabled={busy}
                onClick={() => run(() => api.stopMirror(device.serial))}
                className={`${buttonBase} bg-rose-600 text-white hover:bg-rose-700`}
              >
                종료
              </button>
            </>
          ) : (
            <>
              {device.connection === "wifi" && (
                <button
                  type="button"
                  disabled={busy}
                  onClick={() =>
                    run(() =>
                      api.disconnectDevice(device.serial).then((r) => {
                        if (r.autoReconnectPossible) {
                          notify(
                            "연결을 해제했습니다. 폰의 무선 디버깅이 켜져 있으면 adb가 다시 자동 연결할 수 있습니다(완전히 끊으려면 폰에서 무선 디버깅을 끄세요)",
                          );
                        }
                      }),
                    )
                  }
                  className={`${buttonBase} px-2.5 text-slate-500 hover:bg-slate-100 hover:text-slate-800`}
                >
                  연결 해제
                </button>
              )}
              <button
                type="button"
                disabled={busy || !ready}
                onClick={() => run(() => api.startMirror(device.serial))}
                className={`${buttonBase} bg-indigo-600 text-white hover:bg-indigo-700`}
              >
                미러링 시작
              </button>
            </>
          )}
        </div>
      </div>
      {mirror?.error && !active && <p className="mt-3 rounded-lg bg-rose-50 px-3 py-2 text-xs text-rose-700">{mirror.error}</p>}
      {mirror?.warning && <p className="mt-3 rounded-lg bg-amber-50 px-3 py-2 text-xs text-amber-800">{mirror.warning}</p>}
    </li>
  );
}

/**
 * 지금 연결되지 않은 최근 무선 기기. adb mDNS 자동 연결 시 시리얼이 `adb-…._adb-tls-connect._tcp`로 바뀌므로
 * 통합 행의 별칭 시리얼이나 같은 모델명의 Wi-Fi 기기가 연결돼 있어도 연결된 것으로 본다.
 */
function matchesHardwareSerial(serial: string, hw?: string | null): boolean {
  return Boolean(hw) && serial.startsWith(`adb-${hw}-`);
}

function offlineRecents(recent: RecentWirelessDevice[], devices: DeviceInfo[]): RecentWirelessDevice[] {
  const online = devices.filter((d) => d.state === "device");
  return recent.filter(
    (r) =>
      !online.some(
        (d) =>
          d.serial === r.addr ||
          d.aliasSerials.includes(r.addr) ||
          matchesHardwareSerial(d.serial, r.hardwareSerial) ||
          d.aliasSerials.some((a) => matchesHardwareSerial(a, r.hardwareSerial)) ||
          // 하드웨어 시리얼을 아는 기기는 같은 모델의 다른 폰으로 오인하지 않도록 모델명 대체 매칭을 쓰지 않는다.
          (!r.hardwareSerial && d.connection === "wifi" && r.model !== null && d.model === r.model),
      ),
  );
}

function RecentRow({ item, notify }: { item: RecentWirelessDevice; notify: (m: string) => void }) {
  const [busy, setBusy] = useState(false);
  const run = (action: () => Promise<unknown>) => {
    setBusy(true);
    action()
      .catch((e) => notify(errorText(e)))
      .finally(() => setBusy(false));
  };
  return (
    <li className="flex items-center gap-2 py-1.5 text-sm">
      <WifiIcon className="h-3.5 w-3.5 shrink-0 text-slate-400" />
      <span className="min-w-0 flex-1 truncate text-slate-700">
        {item.model ?? "무선 기기"} <span className="font-mono text-xs text-slate-400">· {item.addr}</span>
      </span>
      <button
        type="button"
        disabled={busy}
        onClick={() =>
          run(async () => {
            const dev = await api.reconnectRecentWirelessDevice(item.addr, item.hardwareSerial);
            const label = dev.model ?? item.model ?? dev.serial;
            notify(dev.serial !== item.addr ? `${label} 무선 연결됨 (새 포트 ${dev.serial})` : `${label} 무선 연결됨`);
          })
        }
        className="rounded-md border border-slate-300 bg-white px-2.5 py-1 text-xs font-medium text-slate-700 hover:bg-slate-50 disabled:opacity-50"
      >
        {busy ? "연결 중…" : "다시 연결"}
      </button>
      <button
        type="button"
        disabled={busy}
        onClick={() => run(() => api.removeRecentWirelessDevice(item.addr))}
        className="rounded-md px-2 py-1 text-xs text-slate-400 hover:bg-slate-100 hover:text-slate-700 disabled:opacity-50"
      >
        삭제
      </button>
    </li>
  );
}

export function DevicesTab({ devices, mirrors, config, tracker, onConfigChange, notify }: Props) {
  const [qrOpen, setQrOpen] = useState(false);
  const readyCount = devices.filter((d) => d.state === "device").length;
  const recents = offlineRecents(config.recentWirelessDevices, devices);

  return (
    <div className="flex h-full flex-col">
      <div className="flex-1 overflow-y-auto px-5 py-4">
        <div className="mb-4 flex items-center justify-between">
          <h1 className="text-sm text-slate-600">
            연결된 기기 <span className="text-lg font-semibold text-slate-900">{readyCount}</span>대
          </h1>
          <button
            type="button"
            onClick={() => setQrOpen(true)}
            className="inline-flex items-center gap-1.5 rounded-lg border border-slate-300 bg-white px-3 py-1.5 text-sm font-medium text-slate-700 hover:bg-slate-50"
          >
            <QrIcon /> + QR 무선 연결
          </button>
        </div>

        {(tracker.state === "retrying" || tracker.state === "failed") && (
          <div className="mb-4 flex items-center justify-between gap-3 rounded-lg border border-amber-200 bg-amber-50 px-3 py-2 text-xs text-amber-800">
            <span>
              {tracker.state === "retrying"
                ? `기기 감시 재연결 중 (${tracker.attempt}/${tracker.maxAttempts})`
                : "기기 감시가 중단되었습니다"}
              {tracker.message ? ` · ${tracker.message}` : ""}
            </span>
            <button
              type="button"
              onClick={() => api.retryTracker().catch((e) => notify(errorText(e)))}
              className="shrink-0 rounded-md bg-amber-600 px-2.5 py-1 font-medium text-white hover:bg-amber-700"
            >
              다시 시도
            </button>
          </div>
        )}

        {devices.length === 0 ? (
          <div className="flex flex-col items-center justify-center rounded-xl border border-dashed border-slate-300 bg-white/60 px-6 py-14 text-center">
            <PhoneIcon className="h-8 w-8 text-slate-400" />
            <p className="mt-3 text-sm font-medium text-slate-700">연결된 기기가 없습니다</p>
            <p className="mt-1 text-xs text-slate-500">
              {tracker.state === "connecting" ? "adb 서버에 연결하는 중입니다" : "USB 디버깅을 켠 폰을 연결하면 자동으로 표시됩니다"}
            </p>
          </div>
        ) : (
          <ul className="space-y-3">
            {devices.map((d) => (
              <DeviceCard key={d.serial} device={d} mirror={mirrors[d.serial]} notify={notify} />
            ))}
          </ul>
        )}

        {recents.length > 0 && (
          <section className="mt-4 rounded-xl border border-slate-200 bg-white px-4 py-2">
            <h2 className="pt-1 text-xs font-medium text-slate-500">최근 무선 기기</h2>
            <ul className="divide-y divide-slate-100">
              {recents.map((r) => (
                <RecentRow key={r.addr} item={r} notify={notify} />
              ))}
            </ul>
          </section>
        )}
      </div>

      <footer className="flex items-center gap-6 border-t border-slate-200 bg-white px-5 py-3">
        <label className="flex items-center gap-2.5 text-sm text-slate-700">
          <Toggle checked={config.audioEnabled} onChange={(v) => onConfigChange({ audioEnabled: v })} label="오디오 전달" />
          오디오 전달
        </label>
        <label className="flex items-center gap-2.5 text-sm text-slate-700">
          <Toggle checked={config.alwaysOnTop} onChange={(v) => onConfigChange({ alwaysOnTop: v })} label="항상 위" />
          항상 위
        </label>
        <span className="hidden text-xs text-slate-400 sm:inline">다음 미러링부터 적용</span>
        <span className="ml-auto rounded-md bg-slate-100 px-2.5 py-1 text-xs font-medium text-slate-600" title="설정 탭에서 변경">
          {qualitySummary(config)}
        </span>
      </footer>

      {qrOpen && <QrPairingModal onClose={() => setQrOpen(false)} notify={notify} />}
    </div>
  );
}
