/**
 * @file tabs/SettingsTab.tsx
 * @brief 설정 탭: 기본 동작(한글 입력 자동 보정 상태 포함) · 앱 동작(트레이 · 종료) · 화질/성능 · 번들 바이너리 정보
 */
import { useEffect, useState, type ReactNode } from "react";
import { Toggle } from "../components/Toggle";
import {
  api,
  BIT_RATE_CHOICES,
  deviceLabel,
  errorText,
  MAX_FPS_CHOICES,
  MAX_SIZE_CHOICES,
  type AppConfig,
  type BundleInfo,
  type DeviceInfo,
  type ImeStatus,
} from "../lib/api";

type Props = {
  devices: DeviceInfo[];
  config: AppConfig;
  ime: ImeStatus;
  onConfigChange: (patch: Partial<AppConfig>) => void;
  notify: (message: string) => void;
};

function Section({ title, children }: { title: string; children: ReactNode }) {
  return (
    <section className="rounded-xl border border-slate-200 bg-white shadow-sm">
      <h2 className="border-b border-slate-100 px-4 py-2.5 text-xs font-semibold tracking-wide text-slate-500">{title}</h2>
      <div className="divide-y divide-slate-100">{children}</div>
    </section>
  );
}

function Row({ title, description, control }: { title: ReactNode; description?: ReactNode; control: ReactNode }) {
  return (
    <div className="flex items-center gap-4 px-4 py-3">
      <div className="min-w-0 flex-1">
        <div className="text-sm font-medium text-slate-800">{title}</div>
        {description && <p className="mt-0.5 text-xs text-slate-500">{description}</p>}
      </div>
      <div className="shrink-0">{control}</div>
    </div>
  );
}

function Segmented<T extends string | number | null>({
  value,
  options,
  label,
  onChange,
}: {
  value: T;
  options: readonly T[];
  label: (v: T) => string;
  onChange: (v: T) => void;
}) {
  return (
    <div className="inline-flex rounded-lg bg-slate-100 p-0.5" role="radiogroup">
      {options.map((opt) => (
        <button
          key={String(opt)}
          type="button"
          role="radio"
          aria-checked={opt === value}
          onClick={() => onChange(opt)}
          className={`rounded-md px-3 py-1 text-xs font-medium transition-colors ${
            opt === value ? "bg-white text-indigo-700 shadow-sm" : "text-slate-600 hover:text-slate-900"
          }`}
        >
          {label(opt)}
        </button>
      ))}
    </div>
  );
}

const IME_BADGE: Record<ImeStatus["state"], { text: string; className: string } | null> = {
  off: null,
  standby: { text: "미러링 시 동작", className: "bg-slate-100 text-slate-600 ring-slate-200" },
  active: { text: "동작 중", className: "bg-emerald-50 text-emerald-700 ring-emerald-200" },
  error: { text: "경고", className: "bg-amber-50 text-amber-800 ring-amber-200" },
};

function ImeBadge({ ime }: { ime: ImeStatus }) {
  const badge = IME_BADGE[ime.state];
  if (!badge) return null;
  return (
    <span
      className={`ml-2 inline-flex rounded-full px-2 py-0.5 align-middle text-[11px] font-medium ring-1 ${badge.className}`}
      title={ime.message ?? undefined}
    >
      {badge.text}
    </span>
  );
}

export function SettingsTab({ devices, config, ime, onConfigChange, notify }: Props) {
  const ready = devices.filter((d) => d.state === "device");
  const [target, setTarget] = useState("");
  const [bundle, setBundle] = useState<BundleInfo | null>(null);
  const [bundleError, setBundleError] = useState<string | null>(null);
  const selected = ready.find((d) => d.serial === target) ?? ready[0];

  useEffect(() => {
    api.getBundleInfo().then(setBundle, (e) => setBundleError(errorText(e)));
  }, []);

  const openKeyboardSettings = () => {
    if (!selected) return;
    api
      .openHardKeyboardSettings(selected.serial)
      .then(() => notify(`${deviceLabel(selected)}에서 물리 키보드 설정을 열었습니다(폰이 잠겨 있으면 잠금 해제 후 표시)`))
      .catch((e) => notify(errorText(e)));
  };

  return (
    <div className="h-full space-y-4 overflow-y-auto px-5 py-4">
      <Section title="기본 동작">
        <Row
          title="미러링 시작 시 폰 화면 자동 끄기"
          description="미러링 중 폰 화면을 끄고, 미러링 종료 시에도 꺼진 상태를 유지합니다"
          control={
            <Toggle
              checked={config.turnScreenOffOnStart}
              onChange={(v) => onConfigChange({ turnScreenOffOnStart: v })}
              label="미러링 시작 시 폰 화면 자동 끄기"
            />
          }
        />
        <Row
          title={
            <>
              한글 입력 자동 보정 (UHID + Windows 영문 자동 전환)
              <ImeBadge ime={ime} />
            </>
          }
          description={
            <>
              미러링 창에 들어가면 Windows 입력기를 영문으로 바꿔 키가 폰에 그대로 전달되게 합니다. 폰 한/영 전환은
              {config.koreanImeAssist && config.koreanHangulKeyRemap ? (
                <>
                  <b className="font-semibold text-slate-700"> PC 한/영 키</b>(한국어 배열 오른쪽 Alt 포함) 또는
                  <b className="font-semibold text-slate-700"> Shift+Space</b>로 합니다
                </>
              ) : (
                <>
                  <b className="font-semibold text-slate-700"> Shift+Space</b> 또는
                  <b className="font-semibold text-slate-700"> Ctrl+Space</b>로 합니다(PC 한/영 키는 폰에 전달되지 않음)
                </>
              )}
              {ime.message && <span className="mt-1 block text-amber-700">{ime.message}</span>}
            </>
          }
          control={
            <Toggle
              checked={config.koreanImeAssist}
              onChange={(v) => onConfigChange({ koreanImeAssist: v })}
              label="한글 입력 자동 보정"
            />
          }
        />
        <Row
          title="미러링 창에서 나올 때 한글 상태 복원"
          description="미러링 창에 들어가기 직전 창이 한글이었는데 영문으로 바뀌어 있으면 한글로 되돌립니다"
          control={
            <Toggle
              checked={config.koreanImeRestore}
              disabled={!config.koreanImeAssist}
              onChange={(v) => onConfigChange({ koreanImeRestore: v })}
              label="미러링 창에서 나올 때 한글 상태 복원"
            />
          }
        />
        <Row
          title={
            <>
              미러링 창에서 PC 한/영 키로 폰 언어 전환
              {ime.keyRemap && (
                <span className="ml-2 inline-flex rounded-full bg-emerald-50 px-2 py-0.5 align-middle text-[11px] font-medium text-emerald-700 ring-1 ring-emerald-200">
                  동작 중
                </span>
              )}
            </>
          }
          description="미러링 창이 앞에 있을 때만 한/영 키(한국어 배열 오른쪽 Alt 포함)를 폰의 Shift+Space로 바꿉니다. 해외 배열 오른쪽 Alt(AltGr)는 건드리지 않고, 미러링이 끝나면 키보드 훅을 해제합니다. 보안 프로그램이 키보드 훅을 경고하면 이 옵션만 끄고 Shift+Space를 쓰세요"
          control={
            <Toggle
              checked={config.koreanHangulKeyRemap}
              disabled={!config.koreanImeAssist}
              onChange={(v) => onConfigChange({ koreanHangulKeyRemap: v })}
              label="미러링 창에서 PC 한/영 키로 폰 언어 전환"
            />
          }
        />
        <Row
          title="폰 물리 키보드 설정 열기"
          description="폰의 물리 키보드 설정(언어 전환 단축키 · 화면 키보드 표시)을 엽니다"
          control={
            <div className="flex items-center gap-2">
              {ready.length > 1 && (
                <select
                  value={selected?.serial ?? ""}
                  onChange={(e) => setTarget(e.target.value)}
                  className="max-w-40 rounded-lg border border-slate-300 bg-white px-2 py-1.5 text-xs text-slate-700"
                  aria-label="대상 기기"
                >
                  {ready.map((d) => (
                    <option key={d.serial} value={d.serial}>
                      {deviceLabel(d)}
                    </option>
                  ))}
                </select>
              )}
              <button
                type="button"
                disabled={!selected}
                onClick={openKeyboardSettings}
                title={selected ? undefined : "연결된 기기가 없습니다"}
                className="rounded-lg border border-slate-300 bg-white px-3 py-1.5 text-xs font-medium text-slate-700 hover:bg-slate-50 disabled:cursor-not-allowed disabled:opacity-50"
              >
                설정 열기
              </button>
            </div>
          }
        />
      </Section>

      <Section title="앱 동작">
        <Row
          title="창 닫기 시 시스템 트레이로 최소화"
          description="창의 X 버튼을 누르면 앱을 끝내지 않고 트레이로 숨깁니다. 완전히 끝내려면 트레이 아이콘 메뉴의 종료를 누르세요"
          control={
            <Toggle
              checked={config.minimizeToTrayOnClose}
              onChange={(v) => onConfigChange({ minimizeToTrayOnClose: v })}
              label="창 닫기 시 시스템 트레이로 최소화"
            />
          }
        />
        <Row
          title="앱 종료 시 실행 중인 미러링 함께 종료"
          description="끄면 앱을 끝내도 미러링 창이 남지만, 한글 입력 자동 보정과 한/영 키 전환은 함께 멈춥니다"
          control={
            <Toggle
              checked={config.stopMirrorsOnExit}
              onChange={(v) => onConfigChange({ stopMirrorsOnExit: v })}
              label="앱 종료 시 실행 중인 미러링 함께 종료"
            />
          }
        />
      </Section>

      <Section title="화질 · 성능 (다음 미러링부터 적용)">
        <Row
          title="해상도 상한"
          description="긴 변 기준 최대 픽셀"
          control={
            <Segmented
              value={config.maxSize}
              options={MAX_SIZE_CHOICES}
              label={(v) => (v === null ? "원본" : String(v))}
              onChange={(v) => onConfigChange({ maxSize: v })}
            />
          }
        />
        <Row
          title="최대 FPS"
          control={
            <Segmented
              value={config.maxFps}
              options={MAX_FPS_CHOICES}
              label={String}
              onChange={(v) => onConfigChange({ maxFps: v })}
            />
          }
        />
        <Row
          title="비트레이트"
          description="높을수록 선명하지만 무선 연결에서 끊김이 늘 수 있습니다"
          control={
            <Segmented
              value={config.videoBitRate}
              options={BIT_RATE_CHOICES}
              label={(v) => `${v}bps`}
              onChange={(v) => onConfigChange({ videoBitRate: v })}
            />
          }
        />
      </Section>

      <Section title="번들 바이너리">
        {bundleError ? (
          <p className="px-4 py-3 text-xs text-rose-700">{bundleError}</p>
        ) : (
          <>
            <Row title="scrcpy" control={<span className="text-xs font-medium text-slate-600">{bundle?.scrcpyVersion ?? "확인 중"}</span>} />
            <Row title="adb" control={<span className="text-xs font-medium text-slate-600">{bundle?.adbVersion ?? "확인 중"}</span>} />
            <Row
              title="경로"
              description={<span className="break-all font-mono">{bundle?.binDir ?? "확인 중"}</span>}
              control={null}
            />
          </>
        )}
      </Section>
    </div>
  );
}
