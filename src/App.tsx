import { useEffect, useState } from "react";
import { ScrollAreaContext } from "./lib/scrollArea";
import { invoke } from "@tauri-apps/api/core";
import tidyIcon from "./assets/tidy-icon.png";
import "./App.css";
import "./oauth.css";
import "./scan.css";
import "./review.css";
import "./history.css";
import { useConnection } from "./hooks/useConnection";
import { AccountArea } from "./components/AccountArea";
import { OAuthSetup } from "./components/OAuthSetup";
import { ScanPage } from "./components/ScanPage";
import { ReviewPage } from "./components/ReviewPage";
import { HistoryPage } from "./components/HistoryPage";
import { switchToBuiltinOauthClient, type DisconnectOutcome } from "./lib/oauth";
import { displayAccountName } from "./lib/displayAccountName";

type Page = "Dashboard" | "Scan" | "Review" | "History";

type HealthStatus = {
  app: "ok";
  database: {
    status: "ok";
    path: string;
    schema_version: number;
  };
};

const pages: { name: Page; label: string; icon: Page; summary: string; emptyTitle: string }[] = [
  { name: "Dashboard", label: "Overview", icon: "Dashboard", summary: "", emptyTitle: "" },
  {
    name: "Scan",
    label: "Drive scan",
    icon: "Scan",
    emptyTitle: "No scans yet",
    summary: "Scan your Drive's file details to find duplicates, large files and files you no longer open.",
  },
  {
    name: "Review",
    label: "Review queue",
    icon: "Review",
    emptyTitle: "Nothing to review",
    summary: "Suggestions from a scan wait here. Nothing changes in your Drive until you approve it.",
  },
  {
    name: "History",
    label: "History",
    icon: "History",
    emptyTitle: "No changes yet",
    summary: "Every move to the trash is listed here, and you can put files back for 30 days.",
  },
];

function App() {
  const [activePage, setActivePage] = useState<Page>("Dashboard");
  const [scrollArea, setScrollArea] = useState<HTMLDivElement | null>(null);

  // Each page opens at its top, since the content area keeps its own scroll.
  useEffect(() => {
    scrollArea?.scrollTo({ top: 0 });
  }, [activePage, scrollArea]);
  const [health, setHealth] = useState<HealthStatus | null>(null);
  const [healthError, setHealthError] = useState<string | null>(null);
  const [showSetup, setShowSetup] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  const currentPage = pages.find((page) => page.name === activePage) ?? pages[0];
  const connection = useConnection();
  const status = connection.status;
  const configured = status?.oauth_configured ?? false;
  const connectedName =
    status?.state === "connected" && status.account
      ? displayAccountName(status.account)
      : null;
  const disconnected = status?.state === "disconnected";
  const oauthSource = status?.oauth_source ?? "none";
  const builtinAvailable = status?.builtin_client_available ?? false;
  const refreshConnection = connection.refresh;

  async function switchToBuiltinClient() {
    try {
      await switchToBuiltinOauthClient();
      setNotice(null);
    } catch (error) {
      setNotice(String(error));
    } finally {
      void connection.refresh();
    }
  }

  // Bring-your-own client stays available as an advanced option, and lets
  // someone on a custom client go back to the built-in one.
  function clientChoice() {
    if (oauthSource === "builtin") {
      return (
        <button className="link-button" type="button" onClick={() => setShowSetup(true)}>
          Advanced: use your own Google client
        </button>
      );
    }
    if (oauthSource === "custom" && builtinAvailable) {
      return (
        <button className="link-button" type="button" onClick={switchToBuiltinClient}>
          Use Tidy's built-in Google client
        </button>
      );
    }
    return null;
  }

  useEffect(() => {
    invoke<HealthStatus>("health_check")
      .then(setHealth)
      .catch((error: unknown) => setHealthError(String(error)));
  }, []);

  function handleDisconnectResult(outcome: DisconnectOutcome | null) {
    if (outcome && !outcome.keychain_cleared) {
      setNotice(
        "Tidy could not fully clear the system keychain. Remove the stored credential manually to be safe."
      );
    } else if (outcome && !outcome.revoked) {
      setNotice(
        "Credentials were removed locally, but Google could not confirm revocation. You can revoke access in your Google account settings."
      );
    } else {
      setNotice(null);
    }
  }

  function heroAction() {
    if (connection.connecting) {
      return (
        <div className="hero-action-stack">
          <button className="primary-action" type="button" disabled>
            Opening Google sign-in…
          </button>
          <button className="link-button" type="button" onClick={connection.cancelConnect}>
            Cancel
          </button>
        </div>
      );
    }
    if (!configured) {
      return (
        <button className="primary-action" type="button" onClick={() => setShowSetup(true)}>
          Set up Google sign-in <span>→</span>
        </button>
      );
    }
    if (status?.state === "connected") {
      return null;
    }
    if (status?.state === "disconnected") {
      return (
        <div className="hero-action-stack">
          <button className="primary-action" type="button" onClick={connection.connect}>
            Reconnect account <span>→</span>
          </button>
          {clientChoice()}
        </div>
      );
    }
    return (
      <div className="hero-action-stack">
        <button className="primary-action" type="button" onClick={connection.connect}>
          Connect Google Drive <span>→</span>
        </button>
        {clientChoice()}
      </div>
    );
  }

  return (
    <div className="app-shell">
      <aside className="sidebar">
        <div className="brand">
          <span className="brand-mark"><img src={tidyIcon} alt="" /></span>
          <div>
            <strong>Tidy</strong>
            <span>your drive, calmly</span>
          </div>
        </div>

        <nav aria-label="Main navigation">
          <span className="nav-label">Workspace</span>
          {pages.map((page) => (
            <button
              className={`nav-item ${activePage === page.name ? "active" : ""}`}
              key={page.name}
              onClick={() => setActivePage(page.name)}
              type="button"
            >
              <NavIcon name={page.icon} />
              {page.label}
            </button>
          ))}
        </nav>

        <div className="sidebar-note">
          <span className="status-dot" />
          <div>
            <strong>Safety first</strong>
            <span>Nothing changes without your approval.</span>
          </div>
        </div>
      </aside>

      <main className="main-content">
        <header className="topbar">
          <span className="page-title">{currentPage.label}</span>
          <AccountArea
            configured={configured}
            connectedAccountName={connectedName}
            disconnected={disconnected}
            authentication={status?.authentication ?? "idle"}
            authMessage={status?.auth_message ?? null}
            controls={{
              connecting: connection.connecting,
              disconnecting: connection.disconnecting,
              connect: connection.connect,
              cancelConnect: connection.cancelConnect,
              disconnect: connection.disconnect,
            }}
            onOpenSetup={() => setShowSetup(true)}
            onDisconnectResult={handleDisconnectResult}
          />
        </header>

        <div className="page-scroll" ref={setScrollArea}>
          <ScrollAreaContext.Provider value={scrollArea}>
            {notice ? (
              <div className="notice-banner" role="status">
                <span>{notice}</span>
                <button type="button" onClick={() => setNotice(null)}>
                  Dismiss
                </button>
              </div>
            ) : null}

            {connection.actionError ? (
              <div className="notice-banner" role="alert">
                <span>{connection.actionError}</span>
                <button type="button" onClick={connection.dismissActionError}>
                  Dismiss
                </button>
              </div>
            ) : null}

            {status?.auth_message ? (
              <div className="notice-banner notice-banner-info" role="status">
                <span>{status.auth_message}</span>
              </div>
            ) : null}

            {activePage === "Dashboard" ? (
              <Dashboard
                health={health}
                healthError={healthError}
                connectedName={connectedName}
                disconnected={disconnected}
                heroAction={heroAction()}
                onOpenScan={() => setActivePage("Scan")}
              />
            ) : activePage === "Scan" ? (
              <ScanPage
                connected={status?.state === "connected"}
                icon={<NavIcon name="Scan" />}
                onScanEnded={refreshConnection}
                onReconnect={connection.connect}
                reconnecting={connection.connecting}
                onOpenReview={() => setActivePage("Review")}
              />
            ) : activePage === "Review" ? (
              <ReviewPage
                connected={status?.state === "connected"}
                icon={<NavIcon name="Review" />}
                onOpenScan={() => setActivePage("Scan")}
                onReconnect={connection.connect}
                reconnecting={connection.connecting}
              />
            ) : activePage === "History" ? (
              <HistoryPage
                connected={status?.state === "connected"}
                icon={<NavIcon name="History" />}
                onOpenReview={() => setActivePage("Review")}
                onReconnect={connection.connect}
                reconnecting={connection.connecting}
              />
            ) : (
              <div className="empty-page">
                <section className="empty-state">
                  <span className="empty-icon" aria-hidden="true">
                    <NavIcon name={currentPage.icon} />
                  </span>
                  <h1>{currentPage.emptyTitle}</h1>
                  <p>{currentPage.summary}</p>
                  <span className="soon-pill">Coming in a later version</span>
                </section>
              </div>
            )}
          </ScrollAreaContext.Provider>
        </div>
      </main>

      {showSetup ? (
        <OAuthSetup
          onSaved={() => {
            setShowSetup(false);
            void connection.refresh();
          }}
          onClose={() => setShowSetup(false)}
        />
      ) : null}
    </div>
  );
}

function NavIcon({ name }: { name: Page }) {
  if (name === "Dashboard") {
    return (
      <svg className="nav-icon" aria-hidden="true" viewBox="0 0 24 24" fill="none">
        <rect x="4" y="4" width="6" height="6" rx="1" stroke="currentColor" strokeWidth="1.8" />
        <rect x="14" y="4" width="6" height="6" rx="1" stroke="currentColor" strokeWidth="1.8" />
        <rect x="4" y="14" width="6" height="6" rx="1" stroke="currentColor" strokeWidth="1.8" />
        <rect x="14" y="14" width="6" height="6" rx="1" stroke="currentColor" strokeWidth="1.8" />
      </svg>
    );
  }

  if (name === "Scan") {
    return (
      <svg className="nav-icon" aria-hidden="true" viewBox="0 0 24 24" fill="none">
        <path d="M4 8V5.5A1.5 1.5 0 0 1 5.5 4H8M16 4h2.5A1.5 1.5 0 0 1 20 5.5V8M4 16v2.5A1.5 1.5 0 0 0 5.5 20H8M20 16v2.5a1.5 1.5 0 0 1-1.5 1.5H16" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
        <circle cx="11.2" cy="11.2" r="3.7" stroke="currentColor" strokeWidth="1.8" />
        <path d="m14 14 2.5 2.5" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
      </svg>
    );
  }

  if (name === "Review") {
    return (
      <svg className="nav-icon" aria-hidden="true" viewBox="0 0 24 24" fill="none">
        <circle cx="12" cy="12" r="8" stroke="currentColor" strokeWidth="1.8" />
        <path d="m8.5 12 2.3 2.3 4.8-5" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
      </svg>
    );
  }

  return (
    <svg className="nav-icon" aria-hidden="true" viewBox="0 0 24 24" fill="none">
      <path d="M4.5 12a7.5 7.5 0 1 0 2.2-5.3L4.5 8.9M4.5 4.9v4h4M12 8.2V12l2.8 1.8" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" strokeLinejoin="round" />
    </svg>
  );
}

function Dashboard({
  health,
  healthError,
  connectedName,
  disconnected,
  heroAction,
  onOpenScan,
}: {
  health: HealthStatus | null;
  healthError: string | null;
  connectedName: string | null;
  disconnected: boolean;
  heroAction: React.ReactNode;
  onOpenScan: () => void;
}) {
  return (
    <div className="dashboard">
      <section className="hero">
        <div>
          <span className="eyebrow">A clearer place to start</span>
          <h1>Your Drive,<br /><em>tidied gently.</em></h1>
          <p>
            {connectedName
              ? `Connected as ${connectedName}. Scan metadata, review suggestions, and approve changes only when you choose.`
              : "Connect your account to find duplicates, reclaim space, and make organization feel manageable."}
          </p>
          {connectedName ? (
            <span className="connected-pill">
              <span className="status-dot" /> Connected
            </span>
          ) : (
            heroAction
          )}
          {disconnected ? (
            <p className="hero-note">Previous local data remains available until you erase it.</p>
          ) : null}
        </div>
        <div className="hero-orbit" aria-hidden="true">
          <div className="orbit orbit-one" />
          <div className="orbit orbit-two" />
          <div className="orbit-core"><img src={tidyIcon} alt="" /></div>
          <span className="orbit-card card-one">duplicates</span>
          <span className="orbit-card card-two">unused files</span>
          <span className="orbit-card card-three">your approval</span>
        </div>
      </section>

      <section className="status-section">
        <div className="section-heading">
          <div>
            <span className="eyebrow">Foundation</span>
            <h2>Ready when you are</h2>
          </div>
          <span className={`health-pill ${health ? "ready" : healthError ? "error" : "checking"}`}>
            <span className="status-dot" />
            {health ? "Local systems ready" : healthError ? "Local systems unavailable" : "Checking local systems"}
          </span>
        </div>
        <div className="status-grid">
          <article className="status-card">
            <span className="card-index">01 / LOCAL</span>
            <h3>Private by design</h3>
            <p>Tidy starts with metadata only. Your files stay in Drive.</p>
          </article>
          <article className="status-card">
            <span className="card-index">02 / DATABASE</span>
            <h3>Local foundation</h3>
            <p>{health ? `SQLite schema v${health.database.schema_version} is initialized.` : healthError ?? "Initializing the local database."}</p>
          </article>
          <article className="status-card accent-card">
            <span className="card-index">03 / ACCOUNT</span>
            <h3>{connectedName ? connectedName : "Connect your Drive"}</h3>
            <p>{connectedName ? "Ready to scan." : "Connect an account to begin organizing your Drive."}</p>
            {connectedName ? (
              <button className="link-button card-link" type="button" onClick={onOpenScan}>
                Go to Drive scan →
              </button>
            ) : null}
          </article>
        </div>
      </section>
    </div>
  );
}

export default App;