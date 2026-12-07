/**
 * @file components/FileTypeIcon.tsx
 * @brief 파일 종류(폴더 · 이미지 · 동영상 · 오디오 · 문서 · 압축 · 기타)별 색상 구분 인라인 SVG 아이콘
 */
import type { ReactNode } from "react";
import type { FileKind } from "../lib/api";

const STYLE: Record<FileKind, { color: string; label: string }> = {
  dir: { color: "text-amber-500", label: "폴더" },
  image: { color: "text-emerald-600", label: "이미지" },
  video: { color: "text-rose-500", label: "동영상" },
  audio: { color: "text-violet-500", label: "오디오" },
  document: { color: "text-sky-600", label: "문서" },
  archive: { color: "text-orange-600", label: "압축 · 설치 파일" },
  other: { color: "text-slate-400", label: "파일" },
};

/** 종류별 문서 모양 안쪽 기호(폴더 제외). */
const GLYPH: Record<Exclude<FileKind, "dir">, ReactNode> = {
  image: (
    <>
      <circle cx="10" cy="12" r="1.3" />
      <path d="m7.5 18 3.2-3.2 1.8 1.8 2-2.1 2 3.5" />
    </>
  ),
  video: <path d="M10 11.5v5.5l4.5-2.75z" />,
  audio: (
    <>
      <path d="M11 17.5V11l4-1v6" />
      <circle cx="9.8" cy="17.5" r="1.2" />
      <circle cx="13.8" cy="16" r="1.2" />
    </>
  ),
  document: <path d="M8.5 12h7M8.5 15h7M8.5 18h4.5" />,
  archive: <path d="M11 3v2h2v2h-2v2h2v2h-2v2.5h2v2.5h-2z" />,
  other: null,
};

const svgBase = {
  fill: "none",
  stroke: "currentColor",
  strokeWidth: 1.6,
  strokeLinecap: "round" as const,
  strokeLinejoin: "round" as const,
  viewBox: "0 0 24 24",
};

export function FileTypeIcon({ kind, className = "h-5 w-5" }: { kind: FileKind; className?: string }) {
  const { color, label } = STYLE[kind];
  return (
    <svg {...svgBase} className={`${className} shrink-0 ${color}`} role="img" aria-label={label}>
      {kind === "dir" ? (
        <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" fill="currentColor" fillOpacity={0.15} />
      ) : (
        <>
          <path d="M14 3H7a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V8z" fill="currentColor" fillOpacity={0.1} />
          <path d="M14 3v5h5" />
          {GLYPH[kind]}
        </>
      )}
    </svg>
  );
}
