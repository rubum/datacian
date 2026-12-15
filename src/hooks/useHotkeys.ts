import { useEffect, useRef } from 'react';
import type { HotkeyHandlers } from '@/types';

const EDITABLE_TAGS = new Set(['INPUT', 'TEXTAREA', 'SELECT']);

function isEditableTarget(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (EDITABLE_TAGS.has(target.tagName)) return true;
  return target.isContentEditable;
}

/**
 * Global workbench shortcuts.
 * Fires everywhere: Cmd/Ctrl+Enter (run), Cmd/Ctrl+K (palette), Escape (dismiss).
 * Fires only outside text fields: Cmd/Ctrl+S (save), Shift+Alt+F (format), F1 (docs).
 */
export function useHotkeys(handlers: HotkeyHandlers): void {
  const ref = useRef(handlers);
  ref.current = handlers;

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      const mod = event.metaKey || event.ctrlKey;
      const key = event.key;
      const editable = isEditableTarget(event.target);

      if (key === 'Escape') {
        ref.current.onEscape?.();
        return;
      }

      if (mod && (key === 'Enter' || key === 'Return')) {
        event.preventDefault();
        ref.current.onRun?.();
        return;
      }

      if (mod && key.toLowerCase() === 'k') {
        event.preventDefault();
        ref.current.onPalette?.();
        return;
      }

      if (editable) return;

      if (mod && key.toLowerCase() === 's') {
        event.preventDefault();
        ref.current.onSave?.();
        return;
      }

      if (event.shiftKey && event.altKey && key.toLowerCase() === 'f') {
        event.preventDefault();
        ref.current.onFormat?.();
        return;
      }

      if (key === 'F1') {
        event.preventDefault();
        ref.current.onFocusEditor?.();
        return;
      }
    };

    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);
}

export default useHotkeys;
