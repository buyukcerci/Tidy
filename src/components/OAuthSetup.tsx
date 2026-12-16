import { useEffect, useRef, useState } from "react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import {
  findDownloadedClientFile,
  importOauthClientFile,
  importOauthClientJson,
  openSetupPage,
  type SetupPage,
} from "../lib/oauth";

type Props = {
  onSaved: () => void;
  onClose: () => void;
};

type Step = {
  title: string;
  short: string;
  page?: SetupPage;
  linkLabel?: string;
  details: string[];
};

// Public pages that each user's own consent screen points to. Google asks
// for a homepage and privacy policy before an app can leave Testing, and
// their domain has to be listed as an authorized domain.
const HOMEPAGE_URL = "https://github.com/buyukcerci/Tidy";
const PRIVACY_URL = "https://github.com/buyukcerci/Tidy/blob/main/PRIVACY.md";
const AUTHORIZED_DOMAIN = "github.com";

const STEPS: Step[] = [
  {
    title: "Create a project",
    short: "A free Google Cloud project",
    page: "create_project",
    linkLabel: "Open project page",
    details: [
      "Sign in with the Google account whose Drive you want to tidy.",
      "Name the project anything you like, for example Tidy, and press Create.",
      "Make sure the new project is selected at the top of the page before the next step.",
    ],
  },
  {
    title: "Turn on Drive API",
    short: "Lets the project read Drive",
    page: "enable_drive_api",
    linkLabel: "Open Google Drive API",
    details: ["Press Enable. It takes a few seconds."],
  },
  {
    title: "Consent screen",
    short: "Name the app",
    page: "consent_screen",
    linkLabel: "Open consent screen",
    details: [
      "Press Get started if Google asks.",
      "App name: Tidy. User support email: your own address.",
      "Audience: External. Contact email: your own address. Agree and press Create.",
    ],
  },
  {
    title: "Add app links",
    short: "Needed before publishing",
    page: "consent_screen",
    linkLabel: "Open branding page",
    details: [
      "On the Branding page, scroll to App domain and paste the two links below.",
      "Under Authorized domains, press Add domain and enter the domain below, then press Save. Google accepts github.com here for your own client.",
    ],
  },
  {
    title: "Publish the app",
    short: "Optional, stops weekly sign-outs",
    page: "audience",
    linkLabel: "Open audience page",
    details: [
      "Press Publish app and confirm. The status should read In production.",
      "If the button stays grey, check that the links from the last step were saved.",
      "You can skip this. Then add your own address under Test users on the same page, and Google will ask you to sign in to Tidy again every 7 days.",
    ],
  },
  {
    title: "Create the client",
    short: "Desktop app, then download",
    page: "create_client",
    linkLabel: "Open client page",
    details: [
      "Application type: Desktop app. Name: Tidy. Press Create.",
      "In the window that opens, press Download JSON.",
    ],
  },
  {
    title: "Add it to Tidy",
    short: "Drop or choose the file",
    details: [],
  },
];

const BRANDING_VALUES = [
  { label: "Application home page", value: HOMEPAGE_URL },
  { label: "Application privacy policy link", value: PRIVACY_URL },
  { label: "Authorized domain", value: AUTHORIZED_DOMAIN },
];

const LAST_STEP = STEPS.length - 1;
const BRANDING_STEP = 3;

function fileName(path: string): string {
  return path.split(/[\\/]/).pop() ?? path;
}

export function OAuthSetup({ onSaved, onClose }: Props) {
  const [step, setStep] = useState(0);
  const [copied, setCopied] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [dragging, setDragging] = useState(false);
  const [downloadedFile, setDownloadedFile] = useState<string | null>(null);
  const [showPaste, setShowPaste] = useState(false);
  const [clientJson, setClientJson] = useState("");
  const fileInput = useRef<HTMLInputElement>(null);
  const onSavedRef = useRef(onSaved);
  onSavedRef.current = onSaved;

  const current = STEPS[step];
  const onFileStep = step === LAST_STEP;

  async function save(run: () => Promise<void>) {
    setBusy(true);
    setError(null);
    try {
      await run();
      onSavedRef.current();
    } catch (saveError) {
      setError(String(saveError));
    } finally {
      setBusy(false);
    }
  }

  // Look in Downloads whenever the file step opens, so a fresh
  // client_secret file can be added with one press.
  useEffect(() => {
    if (!onFileStep) return;
    let active = true;
    findDownloadedClientFile()
      .then((path) => {
        if (active) setDownloadedFile(path);
      })
      .catch(() => {
        if (active) setDownloadedFile(null);
      });
    return () => {
      active = false;
    };
  }, [onFileStep]);

  // Tauri handles file drops natively, so listen on the webview rather
  // than relying on HTML drag events.
  useEffect(() => {
    if (!onFileStep) return;
    let unlisten: (() => void) | undefined;
    let disposed = false;
    getCurrentWebview()
      .onDragDropEvent((event) => {
        const payload = event.payload;
        if (payload.type === "enter" || payload.type === "over") {
          setDragging(true);
        } else if (payload.type === "leave") {
          setDragging(false);
        } else if (payload.type === "drop") {
          setDragging(false);
          const path = payload.paths[0];
          if (path) void save(() => importOauthClientFile(path));
        }
      })
      .then((stop) => {
        if (disposed) stop();
        else unlisten = stop;
      })
      .catch(() => undefined);
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [onFileStep]);

  async function handleOpenPage(page: SetupPage) {
    setError(null);
    try {
      await openSetupPage(page);
    } catch (openError) {
      setError(String(openError));
    }
  }

  async function handlePickedFile(file: File | undefined) {
    if (!file) return;
    const text = await file.text();
    await save(() => importOauthClientJson(text));
  }

  function goTo(next: number) {
    setError(null);
    setStep(Math.max(0, Math.min(LAST_STEP, next)));
  }

  async function copyValue(value: string) {
    try {
      await navigator.clipboard.writeText(value);
      setCopied(value);
    } catch {
      setCopied(null);
    }
  }

  return (
    <div className="modal-backdrop" role="presentation">
      <div className="modal oauth-setup-modal" role="dialog" aria-modal="true" aria-labelledby="oauth-setup-title">
        <div className="modal-header oauth-setup-header">
          <div className="oauth-heading">
            <span className="oauth-mark" aria-hidden="true">
              <svg viewBox="0 0 24 24" fill="none">
                <path d="M8 11V8a4 4 0 0 1 8 0v3" stroke="currentColor" strokeWidth="1.8" strokeLinecap="round" />
                <rect x="5" y="11" width="14" height="10" rx="3" stroke="currentColor" strokeWidth="1.8" />
                <circle cx="12" cy="16" r="1.3" fill="currentColor" />
              </svg>
            </span>
            <div>
              <span className="modal-kicker">Private connection · about 5 minutes</span>
              <h2 id="oauth-setup-title">Set up your Google client</h2>
            </div>
          </div>
          <button className="icon-button" type="button" onClick={onClose} aria-label="Close">
            <svg viewBox="0 0 20 20" aria-hidden="true">
              <path d="m5 5 10 10M15 5 5 15" stroke="currentColor" strokeWidth="1.7" strokeLinecap="round" />
            </svg>
          </button>
        </div>

        <p className="oauth-intro">
          Tidy talks to Google with your own client, so your data never passes through anyone
          else's server. Each step opens the right Google Cloud page in your browser.
        </p>

        <ol className="wizard-steps" aria-label="Setup steps">
          {STEPS.map((item, index) => (
            <li
              key={item.title}
              className={index === step ? "is-current" : index < step ? "is-done" : undefined}
              aria-current={index === step ? "step" : undefined}
            >
              <button type="button" onClick={() => goTo(index)} disabled={index > step}>
                <span>{index < step ? "✓" : index + 1}</span>
                <strong>{item.title}</strong>
              </button>
            </li>
          ))}
        </ol>

        <section className="wizard-panel">
          <h3>
            {step + 1}. {current.title}
            <small>{current.short}</small>
          </h3>

          {current.details.length > 0 ? (
            <ul className="wizard-details">
              {current.details.map((line) => (
                <li key={line}>{line}</li>
              ))}
            </ul>
          ) : null}

          {current.page ? (
            <button className="wizard-link" type="button" onClick={() => handleOpenPage(current.page!)}>
              {current.linkLabel}
              <svg viewBox="0 0 20 20" aria-hidden="true">
                <path d="M8 4H4v12h12v-4M11 4h5v5M16 4l-7 7" stroke="currentColor" strokeWidth="1.6" fill="none" strokeLinecap="round" strokeLinejoin="round" />
              </svg>
            </button>
          ) : null}

          {step === BRANDING_STEP ? (
            <dl className="wizard-values">
              {BRANDING_VALUES.map((item) => (
                <div key={item.label}>
                  <dt>{item.label}</dt>
                  <dd>
                    <code>{item.value}</code>
                    <button className="wizard-text-button" type="button" onClick={() => copyValue(item.value)}>
                      {copied === item.value ? "Copied" : "Copy"}
                    </button>
                  </dd>
                </div>
              ))}
            </dl>
          ) : null}

          {onFileStep ? (
            <>
              {downloadedFile ? (
                <div className="wizard-found">
                  <span>
                    Found <code>{fileName(downloadedFile)}</code> in Downloads.
                  </span>
                  <button
                    className="modal-primary-action"
                    type="button"
                    disabled={busy}
                    onClick={() => save(() => importOauthClientFile(downloadedFile))}
                  >
                    Use this file
                  </button>
                </div>
              ) : null}

              <div className={`drop-zone ${dragging ? "is-dragging" : ""}`}>
                <strong>Drop client_secret .json here</strong>
                <span>or</span>
                <button className="secondary-action" type="button" disabled={busy} onClick={() => fileInput.current?.click()}>
                  Choose file
                </button>
                <input
                  ref={fileInput}
                  type="file"
                  accept=".json,application/json"
                  hidden
                  onChange={(event) => {
                    void handlePickedFile(event.target.files?.[0]);
                    event.target.value = "";
                  }}
                />
              </div>

              <button className="wizard-text-button" type="button" onClick={() => setShowPaste((value) => !value)}>
                {showPaste ? "Hide paste box" : "Paste the JSON instead"}
              </button>

              {showPaste ? (
                <div className={`config-field ${clientJson ? "has-value" : ""}`}>
                  <div className="config-field-heading">
                    <label className="field-label" htmlFor="client-json">Client configuration</label>
                    <span>JSON</span>
                  </div>
                  <textarea
                    id="client-json"
                    className="text-area"
                    value={clientJson}
                    onChange={(event) => setClientJson(event.target.value)}
                    placeholder="Paste the contents of client_secret.json here"
                    spellCheck={false}
                  />
                </div>
              ) : null}

              <p className="wizard-hint">
                When you sign in, Google says it hasn't verified the app. That's expected for your
                own client: choose Advanced, then Go to Tidy.
              </p>
            </>
          ) : null}
        </section>

        {error ? <p className="field-error" role="alert">{error}</p> : null}

        <div className="scope-note">
          <svg viewBox="0 0 20 20" aria-hidden="true"><path d="M10 3.2 16 5.7v4.1c0 3.6-2.5 6.1-6 7.2-3.5-1.1-6-3.6-6-7.2V5.7l6-2.5Z" stroke="currentColor" strokeWidth="1.5" fill="none" /><path d="m7.4 10 1.7 1.7 3.6-3.8" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" strokeLinejoin="round" /></svg>
          <span>Metadata only. Tidy never downloads or reads your file contents.</span>
        </div>

        <div className="modal-actions">
          {step === 0 ? (
            <button className="secondary-action" type="button" onClick={onClose}>
              Not now
            </button>
          ) : (
            <button className="secondary-action" type="button" onClick={() => goTo(step - 1)} disabled={busy}>
              Back
            </button>
          )}
          {onFileStep ? (
            showPaste ? (
              <button
                className="modal-primary-action"
                type="button"
                onClick={() => save(() => importOauthClientJson(clientJson))}
                disabled={busy || clientJson.trim().length === 0}
              >
                {busy ? "Saving..." : "Save and continue"}
              </button>
            ) : null
          ) : (
            <button
              className="modal-primary-action"
              type="button"
              onClick={() => goTo(step + 1)}
            >
              Next
            </button>
          )}
        </div>
      </div>
    </div>
  );
}
