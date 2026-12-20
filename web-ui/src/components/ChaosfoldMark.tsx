import { useId } from 'react';

interface ChaosfoldMarkProps {
  className?: string;
}

/**
 * Chaosfold Workbench brand mark (Glass Duotone 3D Isometric C-Fold on indigo-600 badge).
 * Uses `useId()` so multiple marks on the same document never collide on SVG `<defs>` IDs.
 */
export function ChaosfoldMark({ className = 'h-7 w-7' }: ChaosfoldMarkProps) {
  const uid = useId();
  const bgId = `${uid}-bg`;
  const topId = `${uid}-top`;
  const leftId = `${uid}-left`;
  const botId = `${uid}-bot`;

  return (
    <svg
      xmlns="http://www.w3.org/2000/svg"
      viewBox="0 0 28 28"
      fill="none"
      aria-hidden="true"
      data-testid="chaosfold-brand-mark"
      className={className}
    >
      <defs>
        <linearGradient id={bgId} x1="0" y1="0" x2="28" y2="28" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#4F46E5" />
          <stop offset="100%" stopColor="#3B32B8" />
        </linearGradient>
        <linearGradient id={topId} x1="7" y1="5.5" x2="21" y2="14" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="#FFFFFF" />
          <stop offset="100%" stopColor="#CBE9FF" />
        </linearGradient>
        <linearGradient id={leftId} x1="7" y1="10" x2="14" y2="22.5" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="rgba(255,255,255,0.58)" />
          <stop offset="100%" stopColor="rgba(255,255,255,0.34)" />
        </linearGradient>
        <linearGradient id={botId} x1="14" y1="22.5" x2="21" y2="14" gradientUnits="userSpaceOnUse">
          <stop offset="0%" stopColor="rgba(20,16,80,0.48)" />
          <stop offset="100%" stopColor="rgba(165,180,252,0.35)" />
        </linearGradient>
      </defs>
      <rect width="28" height="28" rx="7" fill={`url(#${bgId})`} />
      <polygon points="14,5.8 20.8,9.8 14,13.8 7.2,9.8" fill={`url(#${topId})`} />
      <polygon points="7.2,9.8 14,13.8 14,22.2 7.2,18.2" fill={`url(#${leftId})`} />
      <polygon points="14,13.8 20.8,18.2 14,22.2" fill={`url(#${botId})`} />
      <path
        d="M7.2,9.8 L14,13.8 L20.8,9.8"
        stroke="rgba(255,255,255,0.95)"
        strokeWidth="0.9"
        strokeLinejoin="round"
      />
      <path d="M14,13.8 V22.2" stroke="rgba(255,255,255,0.72)" strokeWidth="0.85" />
      <path
        d="M14,13.8 L20.8,18.2 L14,22.2"
        stroke="rgba(255,255,255,0.38)"
        strokeWidth="0.7"
        strokeLinejoin="round"
      />
      <circle cx="14" cy="13.8" r="1.15" fill="#FFFFFF" />
    </svg>
  );
}
