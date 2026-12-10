import { useEffect, useRef } from "react";
import { useStore } from "../store";
import { FolderGlyph, Icon } from "../lib/icons";

/**
 * GNOME Files style tab strip. Hidden while only one tab is open, so the
 * window keeps the single-pane Finder look until you actually use tabs.
 */
export function TabBar() {
  const tabs = useStore((s) => s.tabs);
  const activeTabId = useStore((s) => s.activeTabId);
  const activateTab = useStore((s) => s.activateTab);
  const closeTab = useStore((s) => s.closeTab);
  const newTab = useStore((s) => s.newTab);
  const stripRef = useRef<HTMLDivElement>(null);

  // Keep the active tab visible when the strip overflows.
  useEffect(() => {
    const el = stripRef.current?.querySelector(".tab.active");
    el?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [activeTabId, tabs.length]);

  if (tabs.length === 0) return null;

  return (
    <div className={`tabbar${tabs.length === 1 ? " single" : ""}`}>
      <div className="tabstrip" ref={stripRef}>
        {tabs.map((tab) => (
          <div
            key={tab.id}
            className={`tab${tab.id === activeTabId ? " active" : ""}`}
            onClick={() => void activateTab(tab.id)}
            onAuxClick={(e) => {
              // middle click closes, like every browser
              if (e.button === 1) {
                e.preventDefault();
                void closeTab(tab.id);
              }
            }}
            onContextMenu={(e) => {
              e.preventDefault();
              void closeTab(tab.id);
            }}
            title={tab.cwd || tab.name}
          >
            <span className="tab-icon">
              <FolderGlyph size={13} />
            </span>
            <span className="tab-title">{tab.name}</span>
            <button
              className="tab-close"
              title="Close Tab (Ctrl+W)"
              onClick={(e) => {
                e.stopPropagation();
                void closeTab(tab.id);
              }}
            >
              <Icon name="x" size={9} strokeWidth={2.6} />
            </button>
          </div>
        ))}
      </div>
      <button className="tab-new" title="New Tab (Ctrl+T)" onClick={() => void newTab()}>
        <Icon name="plus" size={13} strokeWidth={2} />
      </button>
    </div>
  );
}
