import { createContext, useContext } from "react";

/**
 * The element that scrolls the page content. The sidebar and the top bar stay
 * put, so pages scroll inside this box rather than the window.
 */
export const ScrollAreaContext = createContext<HTMLElement | null>(null);

export function useScrollArea(): HTMLElement | null {
  return useContext(ScrollAreaContext);
}
