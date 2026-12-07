/**
 * @file components/Modal.tsx
 * @brief 네이티브 <dialog> 기반 중앙 모달(기본 확인 버튼 · footer로 확인/취소 등 교체 · 요청 중 닫기 차단)
 */
import { useEffect, useRef, type ReactNode, type SyntheticEvent } from "react";

type Props = {
  open: boolean;
  title: string;
  onClose: () => void;
  children: ReactNode;
  /** 지정 시 기본 `확인` 버튼 대신 표시(ESC · 닫기는 onClose). */
  footer?: ReactNode;
  /** true면 ESC로 닫지 않는다(요청 진행 중 등). */
  preventClose?: boolean;
};

export function Modal({ open, title, onClose, children, footer, preventClose = false }: Props) {
  const ref = useRef<HTMLDialogElement>(null);

  useEffect(() => {
    const dialog = ref.current;
    if (!dialog) return;
    if (open && !dialog.open) dialog.showModal();
    if (!open && dialog.open) dialog.close();
  }, [open]);

  const onCancel = (e: SyntheticEvent<HTMLDialogElement>) => {
    if (preventClose) e.preventDefault();
  };

  // ESC 연타 등으로 cancel 차단을 지나 닫혔는데 아직 열려 있어야 하면 다시 연다(화면 · 상태 불일치 방지).
  const handleClose = () => {
    if (open && preventClose) {
      ref.current?.showModal();
      return;
    }
    onClose();
  };

  return (
    <dialog
      ref={ref}
      onCancel={onCancel}
      onClose={handleClose}
      className="m-auto w-[min(420px,calc(100%-32px))] rounded-xl border border-slate-200 bg-white p-0 text-slate-800 shadow-xl backdrop:bg-slate-900/40"
    >
      <div className="p-5">
        <h2 className="text-base font-semibold">{title}</h2>
        <div className="mt-3 text-sm leading-relaxed text-slate-600">{children}</div>
        <div className="mt-5 flex justify-end gap-2">
          {footer ?? (
            <button
              type="button"
              onClick={onClose}
              className="rounded-lg bg-indigo-600 px-4 py-2 text-sm font-medium text-white hover:bg-indigo-700"
            >
              확인
            </button>
          )}
        </div>
      </div>
    </dialog>
  );
}
