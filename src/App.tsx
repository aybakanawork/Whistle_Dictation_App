import { useEffect, useRef, useState } from "react";
import type {
  KeyboardEvent as ReactKeyboardEvent,
  PointerEvent as ReactPointerEvent,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import "./App.css";

type Theme = "light" | "dark";
type ViewMode = "full" | "floating" | "hidden";
type Model = "tiny" | "base" | "whistle";
type Destination = "window" | "clipboard" | "active_app";
type Status = "Ready" | "Transcribing" | "VAD Silence" | "Error";

// Shape returned by the transcribe_fixture and transcribe_audio_file Rust commands.
type TranscriptResult = {
  text: string;
  language: string;
  ttft_ms: number;
  decode_tps: number;
  raw: string;
  stderr: string;
};

type Word = {
  id: number;
  text: string;
  status: "draft" | "confirmed";
  revised: boolean;
};

// Simulated dictation state. Kept in one object so every update is a pure function.
type Sim = {
  words: Word[];
  cursor: number; // index into SAMPLE_TOKENS of the next simulated word
  nextId: number;
  tick: number;
  silent: boolean; // simulated VAD state
};

const LANGUAGES = [
  { code: "auto", name: "Auto-detect" },
  { code: "en", name: "English" },
  { code: "de", name: "German" },
  { code: "fr", name: "French" },
  { code: "es", name: "Spanish" },
  { code: "it", name: "Italian" },
  { code: "nl", name: "Dutch" },
  { code: "pl", name: "Polish" },
];

const MODELS: { value: Model; label: string; note: string }[] = [
  { value: "tiny", label: "Tiny", note: "Preview only. Not wired yet." },
  { value: "base", label: "Base", note: "Preview only. Not wired yet." },
  { value: "whistle", label: "Whistle", note: "Installed. 16.9 MB. 7 European languages." },
];

const MODE_OPTIONS: { value: ViewMode; label: string }[] = [
  { value: "full", label: "Full" },
  { value: "floating", label: "Floating" },
  { value: "hidden", label: "Hidden" },
];

const THEME_OPTIONS: { value: Theme; label: string }[] = [
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

const DESTINATIONS: { value: Destination; label: string }[] = [
  { value: "window", label: "This window" },
  { value: "clipboard", label: "System clipboard" },
  { value: "active_app", label: "Active application" },
];

const MICS = ["Default microphone (simulated)", "Headset microphone (simulated)"];

const SAMPLE_TOKENS =
  "Let's draft a quick update for the design sync tomorrow morning. We finalized the type scale and the color tokens for both themes. Please review the prototype before the ten o'clock session."
    .split(" ");

// Turns fixture output into confirmed words with unique ids.
function tokenize(text: string, startId: number): Word[] {
  return text
    .split(/\s+/)
    .filter(Boolean)
    .map((t, i): Word => ({ id: startId + i + 1, text: t, status: "confirmed", revised: false }));
}

// One simulated tick: add a draft word unless the simulated VAD is silent,
// and confirm the oldest draft once more than two are pending.
function stepSim(prev: Sim): Sim {
  const tick = prev.tick + 1;
  const silent = tick % 12 >= 10;
  let words = prev.words;
  let nextId = prev.nextId;
  let cursor = prev.cursor;

  const drafts = words.filter((w) => w.status === "draft");
  if (drafts.length > 2) {
    const oldest = drafts[0];
    words = words.map((w): Word =>
      w.id === oldest.id ? { ...w, status: "confirmed", revised: w.id % 5 === 0 } : w,
    );
  }

  if (!silent && cursor < SAMPLE_TOKENS.length) {
    nextId += 1;
    words = [...words, { id: nextId, text: SAMPLE_TOKENS[cursor], status: "draft", revised: false }];
    cursor += 1;
  }

  return { words, cursor, nextId, tick, silent };
}

function StatusChip({ status }: { status: Status }) {
  return (
    <span className="chip" data-status={status} role="status">
      <span className="dot" data-status={status} aria-hidden="true" />
      {status}
    </span>
  );
}

function Segmented<T extends string>({
  label,
  options,
  value,
  onChange,
}: {
  label: string;
  options: { value: T; label: string }[];
  value: T;
  onChange: (v: T) => void;
}) {
  return (
    <div className="seg" role="group" aria-label={label}>
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          className="seg-btn"
          aria-pressed={value === o.value}
          onClick={() => onChange(o.value)}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

function App() {
  const [theme, setTheme] = useState<Theme>("dark");
  const [mode, setMode] = useState<ViewMode>("full");
  const [settingsOpen, setSettingsOpen] = useState(true);
  const [model, setModel] = useState<Model>("whistle");
  const [language, setLanguage] = useState("auto");
  const [audioPath, setAudioPath] = useState("");
  const [speed, setSpeed] = useState(65);
  const [showDrafts, setShowDrafts] = useState(true);
  const [destination, setDestination] = useState<Destination>("window");
  const [mic, setMic] = useState(MICS[0]);

  const [listening, setListening] = useState(false);
  const [level, setLevel] = useState(0);
  const [sim, setSim] = useState<Sim>({ words: [], cursor: 0, nextId: 0, tick: 0, silent: false });

  const [running, setRunning] = useState<"fixture" | "file" | null>(null);
  const busy = running !== null;
  const [result, setResult] = useState<TranscriptResult | null>(null);
  const [error, setError] = useState("");

  const [pill, setPill] = useState({ x: 0, y: 0 });
  const dragRef = useRef<{ startX: number; startY: number; originX: number; originY: number } | null>(
    null,
  );

  const tickMs = 260 + Math.round(speed * 1.4);
  const delayMs = Math.round(120 + (speed - 50) * 0.8);
  const stability = (95.5 + speed * 0.042).toFixed(1);
  const speedLabel = speed < 35 ? "Faster" : speed > 70 ? "More accurate" : "Balanced";

  const status: Status = error
    ? "Error"
    : busy
      ? "Transcribing"
      : listening && sim.silent
        ? "VAD Silence"
        : "Ready";
  const vadState: "off" | "speech" | "silence" = !listening
    ? "off"
    : sim.silent
      ? "silence"
      : "speech";
  const vadLabel = { off: "VAD: Off", speech: "VAD: Speech", silence: "VAD: Silence" }[vadState];

  const visibleWords = showDrafts ? sim.words : sim.words.filter((w) => w.status === "confirmed");
  const langLabel = result?.language || language;

  // Simulated dictation clock.
  useEffect(() => {
    if (!listening) return;
    const id = window.setInterval(() => setSim(stepSim), tickMs);
    return () => window.clearInterval(id);
  }, [listening, tickMs]);

  // Stop once the sample is fully confirmed.
  useEffect(() => {
    const finished =
      sim.cursor >= SAMPLE_TOKENS.length && !sim.words.some((w) => w.status === "draft");
    if (listening && finished) setListening(false);
  }, [listening, sim]);

  // Simulated input level meter.
  useEffect(() => {
    if (!listening) {
      setLevel(0);
      return;
    }
    const id = window.setInterval(() => {
      setLevel(sim.silent ? 3 + Math.random() * 5 : 30 + Math.random() * 60);
    }, 150);
    return () => window.clearInterval(id);
  }, [listening, sim.silent]);

  // Global shortcuts (only while the app window has focus).
  useEffect(() => {
    function onKeyDown(e: globalThis.KeyboardEvent) {
      if (e.altKey && e.code === "Space") {
        e.preventDefault();
        toggleDictation();
      } else if (e.altKey && e.shiftKey && e.code === "KeyD") {
        e.preventDefault();
        setMode((m) => (m === "full" ? "floating" : "full"));
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  });

  function toggleDictation() {
    if (listening) {
      setListening(false);
      setSim((prev) => ({
        ...prev,
        silent: false,
        words: prev.words.map((w): Word => (w.status === "draft" ? { ...w, status: "confirmed" } : w)),
      }));
      return;
    }
    // Starting after a finished sample begins a fresh one.
    setSim((prev) => (prev.cursor >= SAMPLE_TOKENS.length ? { ...prev, words: [], cursor: 0 } : prev));
    setListening(true);
  }

  function clearTranscript() {
    setListening(false);
    setSim((prev) => ({ ...prev, words: [], cursor: 0, tick: 0, silent: false }));
  }

  // Shared by every real transcription. On failure, the previous transcript and result stay on screen.
  async function runTranscription(
    source: "fixture" | "file",
    request: () => Promise<TranscriptResult>,
  ) {
    setRunning(source);
    setError("");
    setListening(false);
    try {
      const r = await request();
      setResult(r);
      setSim((prev) => {
        const words = tokenize(r.text, prev.nextId);
        return {
          words,
          cursor: SAMPLE_TOKENS.length,
          nextId: prev.nextId + words.length,
          tick: 0,
          silent: false,
        };
      });
    } catch (err) {
      setError(String(err));
    } finally {
      setRunning(null);
    }
  }

  function testFixture() {
    return runTranscription("fixture", () => invoke<TranscriptResult>("transcribe_fixture"));
  }

  function transcribeFile(path: string) {
    setAudioPath(path);
    return runTranscription("file", () =>
      invoke<TranscriptResult>("transcribe_audio_file", {
        path,
        language: language === "auto" ? null : language,
      }),
    );
  }

  // Opens the native picker (WAV by default, with an All files option). Cancelling does nothing.
  async function pickAudioFile() {
    let picked: string | null;
    try {
      picked = await open({
        multiple: false,
        directory: false,
        filters: [
          { name: "WAV audio", extensions: ["wav"] },
          { name: "All files", extensions: ["*"] },
        ],
      });
    } catch (err) {
      setError(`Could not open the file picker: ${err}`);
      return;
    }
    if (typeof picked === "string") {
      await transcribeFile(picked);
    }
  }

  const audioName = audioPath ? (audioPath.split(/[\\/]/).pop() ?? audioPath) : "";

  function startDrag(e: ReactPointerEvent<HTMLDivElement>) {
    e.currentTarget.setPointerCapture(e.pointerId);
    dragRef.current = { startX: e.clientX, startY: e.clientY, originX: pill.x, originY: pill.y };
  }

  function moveDrag(e: ReactPointerEvent<HTMLDivElement>) {
    const d = dragRef.current;
    if (!d) return;
    setPill({ x: d.originX + e.clientX - d.startX, y: d.originY + e.clientY - d.startY });
  }

  function endDrag() {
    dragRef.current = null;
  }

  // Keyboard alternative to dragging the floating bar.
  function nudgePill(e: ReactKeyboardEvent<HTMLDivElement>) {
    const step = e.shiftKey ? 48 : 16;
    const moves: Record<string, [number, number]> = {
      ArrowLeft: [-step, 0],
      ArrowRight: [step, 0],
      ArrowUp: [0, -step],
      ArrowDown: [0, step],
    };
    const m = moves[e.key];
    if (!m) return;
    e.preventDefault();
    setPill((p) => ({ x: p.x + m[0], y: p.y + m[1] }));
  }

  const placeholder = busy
    ? "Transcribing..."
    : result && result.text === ""
      ? "No speech recognized. The transcript is empty."
      : listening
        ? "Listening..."
        : "Press Start dictation, or Test Whistle Fixture to run the real model.";

  if (mode === "hidden") {
    return (
      <div className="app" data-theme={theme}>
        <div className="hidden-wrap">
          <section className="hidden-card" aria-label="Hidden mode">
            <h2>Whistle is running quietly</h2>
            <p>
              Press <kbd>Alt</kbd> + <kbd>Space</kbd> to start or pause dictation, or{" "}
              <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>D</kbd> to bring the window back.
            </p>
            <p>System tray integration is not built yet. This card is an in-app preview.</p>
            <div className="row-wrap">
              <button type="button" className="btn btn-primary" onClick={() => setMode("full")}>
                Show full window
              </button>
              <button type="button" className="btn" onClick={() => setMode("floating")}>
                Show floating bar
              </button>
            </div>
          </section>
        </div>
      </div>
    );
  }

  if (mode === "floating") {
    const snippet = visibleWords.slice(-10);
    return (
      <div className="app" data-theme={theme}>
        <div
          className="pill"
          role="region"
          aria-label="Floating dictation bar"
          style={{ transform: `translate(calc(-50% + ${pill.x}px), ${pill.y}px)` }}
        >
          <div
            className="pill-grip"
            tabIndex={0}
            role="button"
            aria-label="Move bar. Arrow keys nudge it, Shift makes bigger steps."
            onPointerDown={startDrag}
            onPointerMove={moveDrag}
            onPointerUp={endDrag}
            onPointerCancel={endDrag}
            onKeyDown={nudgePill}
          />
          <span className="dot" data-status={status} aria-hidden="true" />
          <span className="vad" data-state={vadState}>
            {vadLabel}
          </span>
          <div className="pill-text">
            {snippet.length === 0
              ? "Waiting for speech"
              : snippet.map((w) => (
                  <span key={w.id} className={w.status === "draft" ? "word draft" : "word"}>
                    {w.text}{" "}
                  </span>
                ))}
          </div>
          <button type="button" className="btn" onClick={toggleDictation} disabled={busy}>
            {listening ? "Pause" : "Start"}
          </button>
          <button type="button" className="btn" onClick={testFixture} disabled={busy}>
            Test
          </button>
          <button type="button" className="btn btn-ghost" onClick={() => setMode("full")}>
            Expand
          </button>
          <button type="button" className="btn btn-ghost" onClick={() => setMode("hidden")}>
            Hide
          </button>
        </div>
      </div>
    );
  }

  return (
    <div className="app" data-theme={theme}>
      <header className="topbar">
        <div className="brand">
          <h1>Whistle Dictation</h1>
          <StatusChip status={status} />
        </div>
        <div className="topbar-right">
          <Segmented label="Interface mode" options={MODE_OPTIONS} value={mode} onChange={setMode} />
          <Segmented label="Theme" options={THEME_OPTIONS} value={theme} onChange={setTheme} />
          <button
            type="button"
            className="btn btn-ghost"
            aria-expanded={settingsOpen}
            aria-controls="settings-panel"
            onClick={() => setSettingsOpen((o) => !o)}
          >
            {settingsOpen ? "Hide settings" : "Settings"}
          </button>
        </div>
      </header>

      <div className={settingsOpen ? "workspace" : "workspace no-settings"}>
        <main className="main-col">
          <div className="canvas-head">
            <span>Live transcript | {langLabel}</span>
            <button type="button" className="btn btn-ghost" onClick={clearTranscript} disabled={busy}>
              Clear
            </button>
          </div>

          {error && (
            <p className="error" role="alert">
              {error}
            </p>
          )}

          <div className="canvas">
            {visibleWords.length === 0 ? (
              <p className="placeholder">{placeholder}</p>
            ) : (
              <p className="words">
                {visibleWords.map((w) => (
                  <span key={w.id} className={`word ${w.status}${w.revised ? " revised" : ""}`}>
                    {w.text}{" "}
                  </span>
                ))}
                {listening && <span className="caret" aria-hidden="true" />}
              </p>
            )}
          </div>

          <div className="timeline" aria-hidden="true">
            {sim.words.slice(-48).map((w) => (
              <span key={w.id} className={w.status} title={w.text} />
            ))}
          </div>

          <div className="telemetry" aria-label="Telemetry">
            <span>
              Language <strong>{langLabel}</strong>
            </span>
            <span>
              TTFT <strong>{result ? `${result.ttft_ms.toFixed(0)} ms` : "-"}</strong>
            </span>
            <span>
              Decode <strong>{result ? `${result.decode_tps.toFixed(1)} tok/s` : "-"}</strong>
            </span>
            <span>
              Delay (sim) <strong>{delayMs} ms</strong>
            </span>
            <span>
              Stability (sim) <strong>{stability}%</strong>
            </span>
          </div>

          <div className="actionbar">
            <button type="button" className="btn btn-primary" onClick={testFixture} disabled={busy}>
              {running === "fixture" ? "Transcribing..." : "Test Whistle Fixture"}
            </button>
            <button type="button" className="btn" onClick={pickAudioFile} disabled={busy}>
              {running === "file" ? "Transcribing..." : "Transcribe Audio File..."}
            </button>
            {audioName && (
              <span className="file" title={audioPath}>
                {audioName}
              </span>
            )}
            <button type="button" className="btn" onClick={toggleDictation} disabled={busy}>
              {listening ? "Stop dictation" : "Start dictation"}
            </button>
            <label className="field" htmlFor="mic">
              Microphone
              <select id="mic" value={mic} onChange={(e) => setMic(e.target.value)}>
                {MICS.map((m) => (
                  <option key={m} value={m}>
                    {m}
                  </option>
                ))}
              </select>
            </label>
            <meter min={0} max={100} value={Math.round(level)} aria-label="Simulated input level" />
            <span className="vad" data-state={vadState}>
              {vadLabel}
            </span>
            <span className="hint">
              <kbd>Alt</kbd> + <kbd>Space</kbd> toggle dictation
            </span>
          </div>

          <details className="diagnostics">
            <summary>Diagnostics</summary>
            {result ? (
              <>
                <p className="muted">cactus.exe stdout</p>
                <pre>{result.raw}</pre>
                {result.stderr && (
                  <>
                    <p className="muted">stderr</p>
                    <pre>{result.stderr}</pre>
                  </>
                )}
              </>
            ) : (
              <p className="muted">Run Test Whistle Fixture to see the raw runner output.</p>
            )}
          </details>
        </main>

        {settingsOpen && (
          <aside id="settings-panel" className="settings" aria-label="Settings">
            <h2>Preferences</h2>

            <div className="group">
              <span className="label" id="model-label">
                Model
              </span>
              <div className="model-list" role="group" aria-labelledby="model-label">
                {MODELS.map((m) => (
                  <button
                    key={m.value}
                    type="button"
                    className="model-opt"
                    aria-pressed={model === m.value}
                    onClick={() => setModel(m.value)}
                  >
                    {m.label}
                    <small>{m.note}</small>
                  </button>
                ))}
              </div>
              <p className="muted">Test Whistle Fixture always runs whistle.cact.</p>
            </div>

            <div className="group">
              <div className="row-between">
                <label className="label" htmlFor="speed">
                  Speed vs accuracy
                </label>
                <span className="muted">{speedLabel}</span>
              </div>
              <input
                id="speed"
                type="range"
                min={0}
                max={100}
                value={speed}
                onChange={(e) => setSpeed(Number(e.target.value))}
              />
              <div className="row-between muted">
                <span>Faster</span>
                <span>More accurate</span>
              </div>
            </div>

            <div className="group">
              <label className="label" htmlFor="lang">
                Language
              </label>
              <select id="lang" value={language} onChange={(e) => setLanguage(e.target.value)}>
                {LANGUAGES.map((l) => (
                  <option key={l.code} value={l.code}>
                    {l.name} ({l.code})
                  </option>
                ))}
              </select>
              <p className="muted">
                Used for audio files. Auto-detect lets Whistle pick the language. Supported: en, de,
                fr, es, it, nl and pl.
              </p>
            </div>

            <div className="group row-between">
              <div>
                <div className="label" id="drafts-label">
                  Show draft words
                </div>
                <div className="muted">Tentative words in italics</div>
              </div>
              <button
                type="button"
                role="switch"
                className="switch"
                aria-checked={showDrafts}
                aria-labelledby="drafts-label"
                onClick={() => setShowDrafts((v) => !v)}
              />
            </div>

            <div className="group">
              <label className="label" htmlFor="dest">
                Text destination
              </label>
              <select
                id="dest"
                value={destination}
                onChange={(e) => setDestination(e.target.value as Destination)}
              >
                {DESTINATIONS.map((d) => (
                  <option key={d.value} value={d.value}>
                    {d.label}
                  </option>
                ))}
              </select>
              <p className="muted">Routing is a preview. Text stays in this window for now.</p>
            </div>
          </aside>
        )}
      </div>
    </div>
  );
}

export default App;
