/**
 * @file components/QrPairingModal.tsx
 * @brief QR 무선 연결 모달: QR 코드 스캔(mDNS 자동 pair → connect) · 수동 코드 입력 폴백
 */
import { useEffect, useRef, useState, type FormEvent, type MouseEvent } from "react";
import { api, deviceLabel, errorText, events, type QrSession, type QrStatus } from "../lib/api";

type Props = {
  onClose: () => void;
  notify: (message: string) => void;
};

type Tab = "qr" | "manual";
type QrView = "starting" | "waiting" | "pairing" | "connecting" | "connected" | "timeout" | "error";

const ADDR_RE = /^[A-Za-z0-9.-]+:\d{1,5}$/;
const CODE_RE = /^\d{6}$/;
const CONNECTED_CLOSE_MS = 1200;

const STAGE_TEXT: Record<"pairing" | "connecting" | "connected", string> = {
  pairing: "폰을 찾았습니다 · 페어링 중…",
  connecting: "페어링 완료 · 연결 중…",
  connected: "연결되었습니다",
};

const inputClass =
  "w-full rounded-lg border border-slate-300 px-3 py-2 font-mono text-sm text-slate-800 placeholder:text-slate-400 focus:border-indigo-500 focus:outline-none focus:ring-2 focus:ring-indigo-200";

/** 클라이언트 1차 검사. 최종 검증은 백엔드 경계에서 한다. */
function validateManual(connectAddr: string, pairAddr: string, code: string): string | null {
  if (!ADDR_RE.test(connectAddr)) return "연결 주소는 IP:포트 형식으로 입력하세요(예: 192.168.0.10:41234)";
  if ((pairAddr === "") !== (code === "")) return "최초 페어링에는 페어링 주소와 6자리 코드를 함께 입력하세요";
  if (pairAddr !== "" && !ADDR_RE.test(pairAddr)) return "페어링 주소는 IP:포트 형식으로 입력하세요";
  if (code !== "" && !CODE_RE.test(code)) return "페어링 코드는 숫자 6자리입니다";
  return null;
}

export function QrPairingModal({ onClose, notify }: Props) {
  const dialogRef = useRef<HTMLDialogElement>(null);
  const sessionRef = useRef<string | null>(null);
  const closeTimer = useRef<number | undefined>(undefined);
  const [tab, setTab] = useState<Tab>("qr");
  const [session, setSession] = useState<QrSession | null>(null);
  const [view, setView] = useState<QrView>("starting");
  const [message, setMessage] = useState<string | null>(null);
  const [remaining, setRemaining] = useState(0);

  const [connectAddr, setConnectAddr] = useState("");
  const [pairAddr, setPairAddr] = useState("");
  const [code, setCode] = useState("");
  const [pairOpen, setPairOpen] = useState(false);
  const [manualError, setManualError] = useState<string | null>(null);
  const [manualHint, setManualHint] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const cancelSession = () => {
    const id = sessionRef.current;
    sessionRef.current = null;
    if (id) void api.cancelQrPairing(id).catch(() => undefined);
  };

  const aliveRef = useRef(true);

  const startSession = () => {
    cancelSession();
    setSession(null);
    setView("starting");
    setMessage(null);
    api
      .startQrPairing()
      .then((s) => {
        // 응답 전에 모달이 닫혔으면 방금 시작된 세션을 바로 정리한다.
        if (!aliveRef.current) {
          void api.cancelQrPairing(s.sessionId).catch(() => undefined);
          return;
        }
        sessionRef.current = s.sessionId;
        setSession(s);
        setRemaining(s.timeoutSec);
        setView("waiting");
      })
      .catch((e) => {
        if (!aliveRef.current) return;
        setView("error");
        setMessage(errorText(e));
      });
  };

  const handleStatus = (s: QrStatus) => {
    // 이전(취소 · 교체된) 세션의 늦은 이벤트는 버린다.
    if (s.sessionId !== sessionRef.current) return;
    switch (s.stage) {
      case "pairing":
      case "connecting":
        setView(s.stage);
        break;
      case "connected":
        sessionRef.current = null;
        setView("connected");
        notify(`${s.serial ?? "기기"} 무선 연결됨`);
        closeTimer.current = window.setTimeout(() => dialogRef.current?.close(), CONNECTED_CLOSE_MS);
        break;
      case "paired_need_connect":
        sessionRef.current = null;
        setView("error");
        setMessage("페어링은 완료되었습니다. 연결 포트를 찾지 못해 수동 연결로 전환했습니다");
        setConnectAddr(s.ip ? `${s.ip}:` : "");
        setManualHint(
          `${s.message ? `${s.message} · ` : ""}폰의 무선 디버깅 화면에 표시된 'IP 주소 및 포트'의 포트 번호를 입력해 연결하세요`,
        );
        setManualError(null);
        setTab("manual");
        break;
      case "timeout":
      case "error":
        sessionRef.current = null;
        setView(s.stage);
        setMessage(s.message);
        break;
    }
  };
  const statusHandler = useRef(handleStatus);
  statusHandler.current = handleStatus;

  useEffect(() => {
    const dialog = dialogRef.current;
    if (dialog && !dialog.open) dialog.showModal();
    // 리스너를 먼저 붙인 뒤 세션을 시작한다.
    aliveRef.current = true;
    const unlisten = events.onQrStatus((s) => statusHandler.current(s));
    unlisten.then(() => aliveRef.current && startSession());
    return () => {
      aliveRef.current = false;
      window.clearTimeout(closeTimer.current);
      unlisten.then((u) => u());
      // 닫기 이벤트 없이 사라지는 경우(탭 전환 등)에도 mDNS 세션을 정리한다.
      cancelSession();
    };
  }, []);

  useEffect(() => {
    if (view !== "waiting") return;
    const timer = window.setInterval(() => setRemaining((r) => Math.max(0, r - 1)), 1000);
    return () => window.clearInterval(timer);
  }, [view]);

  // 닫기 버튼 · ESC · 배경 클릭은 모두 dialog `close` 이벤트 하나로 모은다.
  const handleClose = () => {
    aliveRef.current = false;
    cancelSession();
    onClose();
  };

  // `closedby="any"` 미지원 환경 대비 배경 클릭 처리.
  const handleBackdropClick = (e: MouseEvent<HTMLDialogElement>) => {
    const dialog = dialogRef.current;
    if (!dialog || e.target !== dialog || "closedBy" in HTMLDialogElement.prototype) return;
    const r = dialog.getBoundingClientRect();
    const inside = r.top <= e.clientY && e.clientY <= r.bottom && r.left <= e.clientX && e.clientX <= r.right;
    if (!inside) dialog.close();
  };

  const submitManual = (e: FormEvent) => {
    e.preventDefault();
    const c = connectAddr.trim();
    const p = pairOpen ? pairAddr.trim() : "";
    const k = pairOpen ? code.trim() : "";
    const invalid = validateManual(c, p, k);
    setManualError(invalid);
    if (invalid) return;
    setBusy(true);
    api
      .manualPairConnect(p ? { pairAddr: p, code: k, connectAddr: c } : { connectAddr: c })
      .then((device) => {
        notify(`${deviceLabel(device)} 무선 연결됨`);
        dialogRef.current?.close();
      })
      .catch((err) => setManualError(errorText(err)))
      .finally(() => setBusy(false));
  };

  const tabButton = (id: Tab, label: string) => (
    <button
      type="button"
      role="tab"
      aria-selected={tab === id}
      onClick={() => setTab(id)}
      className={`flex-1 rounded-md px-3 py-1.5 text-sm font-medium transition-colors ${
        tab === id ? "bg-white text-indigo-700 shadow-sm" : "text-slate-500 hover:text-slate-800"
      }`}
    >
      {label}
    </button>
  );

  const failed = view === "timeout" || view === "error";

  return (
    <dialog
      ref={dialogRef}
      {...({ closedby: "any" } as Record<string, string>)}
      aria-labelledby="qr-modal-title"
      onClose={handleClose}
      onClick={handleBackdropClick}
      className="m-auto w-[min(440px,calc(100%-32px))] rounded-xl border border-slate-200 bg-white p-0 text-slate-800 shadow-xl backdrop:bg-slate-900/40"
    >
      <div className="p-5">
        <div className="flex items-center justify-between">
          <h2 id="qr-modal-title" className="text-base font-semibold">
            QR 무선 연결
          </h2>
          <button
            type="button"
            aria-label="닫기"
            onClick={() => dialogRef.current?.close()}
            className="rounded-md px-2 py-1 text-lg leading-none text-slate-400 hover:bg-slate-100 hover:text-slate-700"
          >
            ×
          </button>
        </div>

        <div role="tablist" className="mt-3 flex gap-1 rounded-lg bg-slate-100 p-1">
          {tabButton("qr", "QR 코드 스캔")}
          {tabButton("manual", "수동 코드 입력")}
        </div>

        {tab === "qr" ? (
          <div className="mt-4">
            <div className="flex gap-4">
              <div className="flex h-44 w-44 shrink-0 items-center justify-center rounded-lg border border-slate-200 bg-white p-2">
                {session && (view === "waiting" || view === "pairing" || view === "connecting") ? (
                  <img
                    src={`data:image/svg+xml;charset=utf-8,${encodeURIComponent(session.qrSvg)}`}
                    alt="무선 디버깅 페어링 QR 코드"
                    className="h-full w-full [image-rendering:pixelated]"
                  />
                ) : view === "connected" ? (
                  <span className="text-4xl text-emerald-600">✓</span>
                ) : (
                  <span className="text-xs text-slate-400">{view === "starting" ? "QR 생성 중…" : "QR 만료"}</span>
                )}
              </div>
              <ol className="list-decimal space-y-1.5 pl-4 text-xs leading-relaxed text-slate-600">
                <li>
                  폰 <b>개발자 옵션 → 무선 디버깅</b> 켜기
                </li>
                <li>
                  <b>QR 코드로 기기 페어링</b> 누르기
                </li>
                <li>이 QR을 스캔하면 자동으로 연결됩니다</li>
              </ol>
            </div>

            <div
              role="status"
              className={`mt-4 rounded-lg px-3 py-2 text-sm ${
                failed ? "bg-rose-50 text-rose-700" : view === "connected" ? "bg-emerald-50 text-emerald-700" : "bg-slate-50 text-slate-700"
              }`}
            >
              {view === "starting" && "준비 중…"}
              {view === "waiting" && (
                <span className="flex items-center gap-2">
                  <span className="h-1.5 w-1.5 animate-pulse rounded-full bg-indigo-500" />
                  스캔 대기 중 · {remaining}초 남음
                </span>
              )}
              {(view === "pairing" || view === "connecting" || view === "connected") && STAGE_TEXT[view]}
              {failed && (message ?? "연결하지 못했습니다")}
            </div>

            {failed && (
              <div className="mt-3 flex gap-2">
                <button
                  type="button"
                  onClick={startSession}
                  className="rounded-lg bg-indigo-600 px-3.5 py-2 text-sm font-medium text-white hover:bg-indigo-700"
                >
                  다시 시도
                </button>
                <button
                  type="button"
                  onClick={() => setTab("manual")}
                  className="rounded-lg border border-slate-300 bg-white px-3.5 py-2 text-sm font-medium text-slate-700 hover:bg-slate-50"
                >
                  수동 코드 입력
                </button>
              </div>
            )}

            <p className="mt-3 text-xs leading-relaxed text-slate-500">
              PC와 폰이 같은 Wi-Fi에 있어야 합니다. 처음 사용할 때 Windows 방화벽 알림이 뜨면 <b>허용</b>을 눌러야 자동 탐색됩니다.
              방화벽 · 사내망에서 막히면 <b>수동 코드 입력</b>을 사용하세요.
            </p>
          </div>
        ) : (
          <form className="mt-4 space-y-3" onSubmit={submitManual} noValidate>
            {manualHint && <p className="rounded-lg bg-amber-50 px-3 py-2 text-xs leading-relaxed text-amber-800">{manualHint}</p>}
            <label className="block">
              <span className="text-xs font-medium text-slate-700">연결 주소 (IP:포트)</span>
              <input
                className={`${inputClass} mt-1`}
                value={connectAddr}
                onChange={(e) => setConnectAddr(e.target.value)}
                placeholder="192.168.0.10:41234"
                inputMode="url"
                autoComplete="off"
                spellCheck={false}
                required
                autoFocus
              />
              <span className="mt-1 block text-xs text-slate-500">폰 무선 디버깅 화면의 ‘IP 주소 및 포트’</span>
            </label>

            <details
              open={pairOpen}
              onToggle={(e) => setPairOpen(e.currentTarget.open)}
              className="rounded-lg border border-slate-200 px-3 py-2"
            >
              <summary className="cursor-pointer text-xs font-medium text-slate-700">최초 페어링 (이 PC와 처음 연결할 때만)</summary>
              <div className="mt-2 space-y-2">
                <p className="text-xs text-slate-500">폰에서 무선 디버깅 → 페어링 코드로 기기 페어링 화면의 값을 입력하세요</p>
                <div className="flex gap-2">
                  <label className="block flex-1">
                    <span className="text-xs text-slate-600">페어링 주소 (IP:포트)</span>
                    <input
                      className={`${inputClass} mt-1`}
                      value={pairAddr}
                      onChange={(e) => setPairAddr(e.target.value)}
                      placeholder="192.168.0.10:37011"
                      autoComplete="off"
                      spellCheck={false}
                    />
                  </label>
                  <label className="block w-28">
                    <span className="text-xs text-slate-600">6자리 코드</span>
                    <input
                      className={`${inputClass} mt-1 tracking-widest`}
                      value={code}
                      onChange={(e) => setCode(e.target.value.replace(/\D/g, "").slice(0, 6))}
                      placeholder="123456"
                      inputMode="numeric"
                      autoComplete="one-time-code"
                      maxLength={6}
                    />
                  </label>
                </div>
              </div>
            </details>

            {manualError && (
              <p role="alert" className="rounded-lg bg-rose-50 px-3 py-2 text-xs leading-relaxed text-rose-700">
                {manualError}
              </p>
            )}

            <div className="flex justify-end">
              <button
                type="submit"
                disabled={busy}
                className="rounded-lg bg-indigo-600 px-4 py-2 text-sm font-medium text-white hover:bg-indigo-700 disabled:cursor-not-allowed disabled:opacity-50"
              >
                {busy ? "연결 중…" : pairOpen && (pairAddr || code) ? "페어링 후 연결" : "연결"}
              </button>
            </div>
          </form>
        )}
      </div>
    </dialog>
  );
}
