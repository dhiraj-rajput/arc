import { useInput } from "ink";
import { useEffect, useState } from "react";

/** Up/down (or k/j) selection in a list of `count` rows; the index stays in range as rows come and go. */
export function useSelection(count: number, active: boolean): number {
  const [index, setIndex] = useState(0);

  useEffect(() => {
    setIndex((current) => Math.min(current, Math.max(0, count - 1)));
  }, [count]);

  useInput(
    (input, key) => {
      if (key.upArrow || input === "k") {
        setIndex((current) => Math.max(0, current - 1));
      } else if (key.downArrow || input === "j") {
        setIndex((current) => Math.min(Math.max(0, count - 1), current + 1));
      }
    },
    { isActive: active },
  );

  return index;
}
