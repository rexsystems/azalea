import { useEffect, useState } from "react";
import { SHOW_HOME_EVENT, getStoredShowHome } from "../lib/settings";

export function useShowHome(): boolean {
  const [show, setShow] = useState(getStoredShowHome);

  useEffect(() => {
    const sync = () => setShow(getStoredShowHome());
    window.addEventListener(SHOW_HOME_EVENT, sync);
    window.addEventListener("storage", sync);
    return () => {
      window.removeEventListener(SHOW_HOME_EVENT, sync);
      window.removeEventListener("storage", sync);
    };
  }, []);

  return show;
}
