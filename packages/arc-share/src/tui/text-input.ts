import { useInput } from "ink";
import { useRef, useState } from "react";

interface TextInputOptions {
  /** Only the field that is showing may take keys. */
  active: boolean;
  onSubmit: (value: string) => void;
  onCancel: () => void;
  /** Characters that may be typed or pasted; everything else is dropped. */
  accept?: (char: string) => boolean;
}

const isPrintable = (char: string): boolean => char >= " " && char !== "\u007f";

/** A single-line text field. Pasted text arrives as one chunk and is handled like typing. */
export function useTextInput(options: TextInputOptions): string {
  const [value, setValue] = useState("");
  const latest = useRef("");
  const update = (next: string) => {
    latest.current = next;
    setValue(next);
  };

  useInput(
    (input, key) => {
      if (key.escape) {
        options.onCancel();
      } else if (key.return) {
        options.onSubmit(latest.current);
      } else if (key.backspace || key.delete) {
        update(latest.current.slice(0, -1));
      } else if (!key.ctrl && !key.meta) {
        const accepted = [...input].filter((c) => isPrintable(c) && (options.accept?.(c) ?? true));
        if (accepted.length > 0) {
          update(latest.current + accepted.join(""));
        }
      }
    },
    { isActive: options.active },
  );

  return value;
}
