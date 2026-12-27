import { useState, useRef, useEffect, useCallback } from 'react';
import { ChevronUp, ChevronDown, Clock } from 'lucide-react';
import { cn } from '@/lib/utils';

interface ClipTimePickerProps {
  label: string;
  valueSec: number | null;
  onChangeSec: (nextSec: number | null) => void;
  maxSec?: number;
  showHours: boolean;
  onEnableHours?: () => void;
  unitLabels: { h: string; m: string; s: string; addHours: string };
}

type UnitKey = 'h' | 'm' | 's';

function splitHms(totalSec: number): { h: number; m: number; s: number } {
  const safe = Math.max(0, Math.floor(totalSec));
  const h = Math.floor(safe / 3600);
  const m = Math.floor((safe % 3600) / 60);
  const s = safe % 60;
  return { h, m, s };
}

function clampSeconds(sec: number, maxSec?: number): number {
  const nonNeg = Math.max(0, Math.floor(sec));
  if (maxSec !== undefined && maxSec > 0) {
    return Math.min(nonNeg, Math.floor(maxSec));
  }
  return nonNeg;
}

/**
 * Alarm-clock-style segmented time picker (`HH : MM : SS` or `MM : SS`).
 * Click any digit pill to pick from a scrollable 00..59 / 00..maxH list,
 * use the +/- micro-steppers or mouse wheel, or type digits directly.
 */
export function ClipTimePicker({
  label,
  valueSec,
  onChangeSec,
  maxSec,
  showHours,
  onEnableHours,
  unitLabels,
}: ClipTimePickerProps) {
  const [openUnit, setOpenUnit] = useState<UnitKey | null>(null);
  const [draftUnit, setDraftUnit] = useState<{ unit: UnitKey; text: string } | null>(null);
  const containerRef = useRef<HTMLDivElement>(null);
  const activeOptionRef = useRef<HTMLButtonElement | null>(null);

  const effectiveSec = valueSec ?? 0;
  const { h, m, s } = splitHms(effectiveSec);

  const maxH = maxSec && maxSec > 0 ? Math.max(0, Math.floor(maxSec / 3600)) : 23;

  const commitHms = useCallback(
    (nextH: number, nextM: number, nextS: number) => {
      const total = nextH * 3600 + nextM * 60 + nextS;
      onChangeSec(clampSeconds(total, maxSec));
    },
    [maxSec, onChangeSec]
  );

  const stepUnit = useCallback(
    (unit: UnitKey, delta: number) => {
      const step = unit === 'h' ? 3600 : unit === 'm' ? 60 : 1;
      onChangeSec(clampSeconds(effectiveSec + delta * step, maxSec));
    },
    [effectiveSec, maxSec, onChangeSec]
  );

  const setUnitValue = useCallback(
    (unit: UnitKey, val: number) => {
      const safe = Math.max(0, val);
      if (unit === 'h') commitHms(Math.min(safe, maxH), m, s);
      else if (unit === 'm') commitHms(h, Math.min(safe, 59), s);
      else commitHms(h, m, Math.min(safe, 59));
    },
    [commitHms, h, m, maxH, s]
  );

  useEffect(() => {
    if (!openUnit) return;
    const onPointerDown = (e: MouseEvent) => {
      if (containerRef.current && !containerRef.current.contains(e.target as Node)) {
        setOpenUnit(null);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') {
        e.stopPropagation();
        setOpenUnit(null);
      }
    };
    document.addEventListener('mousedown', onPointerDown);
    document.addEventListener('keydown', onKeyDown, true);
    return () => {
      document.removeEventListener('mousedown', onPointerDown);
      document.removeEventListener('keydown', onKeyDown, true);
    };
  }, [openUnit]);

  useEffect(() => {
    if (openUnit && activeOptionRef.current) {
      activeOptionRef.current.scrollIntoView({ block: 'center' });
    }
  }, [openUnit]);

  const units: { key: UnitKey; val: number; maxOpt: number; unitLabel: string }[] = showHours
    ? [
        { key: 'h', val: h, maxOpt: maxH, unitLabel: unitLabels.h },
        { key: 'm', val: m, maxOpt: 59, unitLabel: unitLabels.m },
        { key: 's', val: s, maxOpt: 59, unitLabel: unitLabels.s },
      ]
    : [
        { key: 'm', val: m, maxOpt: 59, unitLabel: unitLabels.m },
        { key: 's', val: s, maxOpt: 59, unitLabel: unitLabels.s },
      ];

  return (
    <div ref={containerRef} className="space-y-1 relative">
      <div className="flex items-center justify-between gap-1">
        <span className="text-[10px] font-medium text-muted-foreground">{label}</span>
        {!showHours && onEnableHours && (
          <button
            type="button"
            onClick={onEnableHours}
            className="inline-flex items-center gap-0.5 text-[10px] font-medium text-primary/80 hover:text-primary transition-colors"
            title={unitLabels.addHours}
          >
            <Clock className="h-2.5 w-2.5" />
            {unitLabels.addHours}
          </button>
        )}
      </div>

      <div
        dir="ltr"
        className="flex items-center justify-between gap-0.5 rounded-xl border border-input bg-background px-1.5 py-1 shadow-xs"
      >
        {units.map((u, idx) => {
          const isOpen = openUnit === u.key;
          const displayStr =
            draftUnit?.unit === u.key ? draftUnit.text : String(u.val).padStart(2, '0');
          const options = Array.from({ length: u.maxOpt + 1 }, (_, i) => i);

          return (
            <div key={u.key} className="flex items-center flex-1 min-w-0">
              {idx > 0 && (
                <span className="text-xs font-mono font-bold text-muted-foreground/60 px-0.5 select-none">
                  :
                </span>
              )}
              <div
                className="relative flex flex-col items-center flex-1 min-w-0"
                onWheel={(e) => {
                  e.preventDefault();
                  stepUnit(u.key, e.deltaY < 0 ? 1 : -1);
                }}
              >
                <button
                  type="button"
                  tabIndex={-1}
                  onClick={() => stepUnit(u.key, 1)}
                  className="w-full flex items-center justify-center h-3 text-muted-foreground/70 hover:text-foreground transition-colors"
                  aria-label={`Increment ${u.unitLabel}`}
                >
                  <ChevronUp className="h-3 w-3" />
                </button>

                <div className="relative w-full">
                  <input
                    type="text"
                    inputMode="numeric"
                    autoComplete="off"
                    spellCheck={false}
                    aria-label={`${label} ${u.unitLabel}`}
                    value={displayStr}
                    onFocus={(e) => {
                      setOpenUnit(u.key);
                      setDraftUnit({ unit: u.key, text: String(u.val).padStart(2, '0') });
                      e.currentTarget.select();
                    }}
                    onClick={() => setOpenUnit(u.key)}
                    onChange={(e) => {
                      const digits = e.target.value.replace(/\D/g, '').slice(0, 2);
                      setDraftUnit({ unit: u.key, text: digits });
                      if (digits.length > 0) {
                        const num = parseInt(digits, 10);
                        if (!Number.isNaN(num)) {
                          setUnitValue(u.key, num);
                        }
                      }
                    }}
                    onBlur={() => setDraftUnit(null)}
                    onKeyDown={(e) => {
                      if (e.key === 'ArrowUp') {
                        e.preventDefault();
                        stepUnit(u.key, 1);
                      } else if (e.key === 'ArrowDown') {
                        e.preventDefault();
                        stepUnit(u.key, -1);
                      } else if (e.key === 'Enter') {
                        setOpenUnit(null);
                      }
                    }}
                    className={cn(
                      'w-full text-center font-mono text-xs font-semibold tabular-nums rounded-md py-0.5 outline-none transition-colors cursor-pointer',
                      isOpen
                        ? 'bg-primary/15 text-primary ring-1 ring-primary/40'
                        : 'bg-muted/40 hover:bg-muted text-foreground'
                    )}
                  />

                  {isOpen && (
                    <div
                      role="listbox"
                      className="absolute left-0 right-0 top-full mt-1 z-50 max-h-40 overflow-y-auto rounded-xl border border-border bg-popover p-1 shadow-lg"
                    >
                      {options.map((opt) => {
                        const selected = opt === u.val;
                        return (
                          <button
                            key={opt}
                            ref={selected ? activeOptionRef : undefined}
                            type="button"
                            onMouseDown={(e) => {
                              // Commit before input blur clears focus
                              e.preventDefault();
                              setUnitValue(u.key, opt);
                              setDraftUnit(null);
                              setOpenUnit(null);
                            }}
                            className={cn(
                              'w-full rounded-md py-1 text-center font-mono text-xs tabular-nums transition-colors',
                              selected
                                ? 'bg-primary text-primary-foreground font-semibold'
                                : 'text-popover-foreground hover:bg-accent'
                            )}
                          >
                            {String(opt).padStart(2, '0')}
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>

                <div className="flex items-center justify-center gap-0.5 w-full">
                  <button
                    type="button"
                    tabIndex={-1}
                    onClick={() => stepUnit(u.key, -1)}
                    className="flex items-center justify-center h-3 px-1 text-muted-foreground/70 hover:text-foreground transition-colors"
                    aria-label={`Decrement ${u.unitLabel}`}
                  >
                    <ChevronDown className="h-3 w-3" />
                  </button>
                  <span className="text-[9px] font-medium text-muted-foreground select-none">
                    {u.unitLabel}
                  </span>
                </div>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}
