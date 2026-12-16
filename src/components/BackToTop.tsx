import { useEffect, useState } from "react";
import { useScrollArea } from "../lib/scrollArea";

const SHOW_AFTER_PX = 600;

/**
 * Round button that scrolls the content area back to the top. It shows once
 * the page has scrolled a fair way down. Place it inside a `.review-dock`,
 * which keeps it floating at the bottom right of the content.
 */
export function BackToTop() {
  const area = useScrollArea();
  const [scrolledDown, setScrolledDown] = useState(false);

  useEffect(() => {
    const target: HTMLElement | Window = area ?? window;
    const read = () => (area ? area.scrollTop : window.scrollY);
    const check = () => setScrolledDown(read() > SHOW_AFTER_PX);
    check();
    target.addEventListener("scroll", check, { passive: true });
    return () => target.removeEventListener("scroll", check);
  }, [area]);

  if (!scrolledDown) return null;

  function backToTop() {
    const reduce = window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    (area ?? window).scrollTo({ top: 0, behavior: reduce ? "auto" : "smooth" });
  }

  return (
    <button className="review-top" type="button" onClick={backToTop} aria-label="Back to top" title="Back to top">
      <svg viewBox="0 0 24 24" width="22" height="22" aria-hidden="true">
        <path
          d="M12 19V5M5.5 11.5 12 5l6.5 6.5"
          fill="none"
          stroke="currentColor"
          strokeWidth="2.2"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    </button>
  );
}
