import { Fragment, useEffect, useRef, useState } from "react";
import type { KeyboardEvent as ReactKeyboardEvent, PointerEvent as ReactPointerEvent } from "react";
import { convertFileSrc, invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import "./App.css";

type Theme = "light" | "dark";
type ViewMode = "full" | "floating";
type Model = "tiny" | "base" | "whistle";
// "active_app" types confirmed text into the focused window. "window" keeps it in this panel only.
type Destination = "window" | "active_app";
type VadState = "silence" | "speaking" | "hangover";
type Status = "Ready" | "Listening" | "Speaking" | "VAD Silence" | "Finishing" | "Transcribing" | "Error";
type TextView = "stabilized" | "raw";
type Tab = "live" | "debug";

// Payload of the live-state event and live_status command.
type LiveStateEvent = {
  running: boolean;
  capturing: boolean;
  transcribing: boolean;
  pending_jobs: number;
};

// Returned by live_debug_files.
type DebugFile = { name: string; path: string; seconds: number };

// Returned by transcribe_fixture and transcribe_audio_file.
type TranscriptResult = {
  text: string;
  runner_text?: string;
  language: string;
  ttft_ms: number;
  decode_tps: number;
  raw: string;
  stderr: string;
  // Per-word model probabilities. Present only when word timestamps were requested.
  words?: WordScore[];
};

// One word and the model's probability for it (0 to 1).
type WordScore = { word: string; start: number; end: number; probability: number };

// One row in the Debug audio results table.
type BatchResult = {
  text: string;
  // Mean word probability (0 to 1), or null when the model gave no scores.
  confidence: number | null;
  // Up to three least certain words, such as "word 42%".
  low: string[];
};

// Returned by live_debug_config. `dir` is where debug WAVs are saved.
type DebugConfig = {
  enabled: boolean;
  dir: string;
};

// Returned by live_start.
type LiveInfo = {
  device: string;
  input_rate: number;
  channels: number;
  sample_format: string;
  sample_rate: number;
  buffer: string;
};

// Payload of the live-tick event: one 2 s decode, split across the three stages.
type TickEvent = {
  tick: number;
  utterance: number;
  sample_rate: number;
  rms_level: number;
  vad_state: VadState;
  window_sec: number;
  xruns: number;
  speech_end_ms: number;
  // Last speech frame to the text in the target app, in ms.
  e2e_ms: number;
  process_ms: number;
  debug_wav: string;
  queued_ticks: number;
  ttft_ms: number;
  decode_tps: number;
  raw_text: string;
  lcp_len: number;
  anchor_offset: number;
  anchor_method: string;
  committed_count: number;
  committed_new: number;
  tentative_count: number;
  final_flush: boolean;
  confirmed_text: string;
  tentative_text: string;
};

// One utterance (live) or one file/fixture run.
type Segment = {
  id: number;
  confirmed: string;
  tentative: string;
  raw: string;
  start: number; // unix ms when speech started (live) or when the run finished
  speechEnd: number; // unix ms of the last speech frame, from the latest tick
  session: number; // increments on each Start, so a new session begins a new paragraph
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
];

const THEME_OPTIONS: { value: Theme; label: string }[] = [
  { value: "light", label: "Light" },
  { value: "dark", label: "Dark" },
];

const TEXT_VIEW_OPTIONS: { value: TextView; label: string }[] = [
  { value: "stabilized", label: "LocalAgreement-2" },
  { value: "raw", label: "Raw runner output" },
];

const DESTINATIONS: { value: Destination; label: string }[] = [
  { value: "active_app", label: "Type into the focused app" },
  { value: "window", label: "This panel only" },
];

const MAX_SEGMENTS = 20;
const MAX_TICKS = 50;
// Only a pause longer than this starts a new paragraph. Shorter pauses join with a space.
const PARAGRAPH_GAP_MS = 3000;

// Decides what sits between two segments: a space, or a paragraph break for a long pause or a new session.
function joinBreak(prev: Segment, next: Segment): "space" | "paragraph" {
  if (prev.session !== next.session) return "paragraph";
  return next.start - prev.speechEnd > PARAGRAPH_GAP_MS ? "paragraph" : "space";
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

function errorText(err: unknown): string {
  return typeof err === "string" ? err : String(err);
}

function escapeTableCell(text: string): string {
  return text.replace(/\|/g, "\\|").replace(/[\r\n]+/g, " ").trim();
}

// Mean word probability plus the weakest words, for the Debug audio table.
function scoreWords(words: WordScore[] | undefined): Pick<BatchResult, "confidence" | "low"> {
  const scored = (words ?? []).filter((w) => Number.isFinite(w.probability));
  if (scored.length === 0) return { confidence: null, low: [] };
  const confidence = scored.reduce((sum, w) => sum + w.probability, 0) / scored.length;
  const low = [...scored]
    .sort((a, b) => a.probability - b.probability)
    .slice(0, 3)
    .map((w) => `${w.word} ${Math.round(w.probability * 100)}%`);
  return { confidence, low };
}

function confidenceLevel(confidence: number | null): "low" | "mid" | "high" {
  if (confidence === null) return "low";
  if (confidence < 0.7) return "low";
  if (confidence < 0.9) return "mid";
  return "high";
}

// Shows the mean word confidence of one Debug audio result.
function ConfidenceCell({ result }: { result?: BatchResult }) {
  if (!result || result.confidence === null) return <span className="conf-none">-</span>;
  return (
    <span
      className={`conf conf-${confidenceLevel(result.confidence)}`}
      title={
        result.low.length > 0
          ? `Least certain words: ${result.low.join(", ")}`
          : "Mean word confidence"
      }
    >
      {Math.round(result.confidence * 100)}%
    </span>
  );
}

function formatDebugResultsForAI(
  files: DebugFile[],
  results: Record<string, BatchResult>,
  lang: string,
  sourceDir: string,
): string {
  const transcribed = files.filter((f) => {
    const r = results[f.path];
    return Boolean(r && r.text && r.text !== "...");
  });
  const lines = [
    `Audio transcriptions (${transcribed.length}/${files.length} files, language: ${lang})`,
  ];
  if (sourceDir) {
    lines.push(`Source: ${sourceDir}`);
  }
  lines.push(
    "",
    "| File | Length (s) | Confidence | Transcription |",
    "| --- | --- | --- | --- |",
  );
  for (const f of transcribed) {
    const r = results[f.path];
    const conf = r.confidence === null ? "n/a" : `${Math.round(r.confidence * 100)}%`;
    lines.push(
      `| ${escapeTableCell(f.name)} | ${f.seconds.toFixed(1)}s | ${conf} | ${escapeTableCell(r.text)} |`,
    );
  }
  return lines.join("\n");
}

async function copyTextToClipboard(text: string): Promise<void> {
  if (navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return;
    } catch {
      // Fall through to execCommand fallback if WebView denies Clipboard API.
    }
  }
  const el = document.createElement("textarea");
  el.value = text;
  el.setAttribute("readonly", "");
  el.style.position = "fixed";
  el.style.opacity = "0";
  document.body.appendChild(el);
  el.select();
  const ok = document.execCommand("copy");
  document.body.removeChild(el);
  if (!ok) {
    throw new Error("Clipboard copy was blocked.");
  }
}

const PREFS_KEY = "whistle.prefs.v1";

type SavedPrefs = {
  theme?: Theme;
  language?: string;
  showDrafts?: boolean;
  allowCommas?: boolean;
  destination?: Destination;
  debugAudioEnabled?: boolean;
  // Names and terms from Settings, one per line, kept as typed.
  personalTerms?: string;
};

function termsFromText(text: string): string[] {
  return text
    .split(/\r?\n/)
    .map((t) => t.trim())
    .filter(Boolean);
}

function loadPrefs(): SavedPrefs {
  try {
    const raw = window.localStorage?.getItem(PREFS_KEY);
    if (!raw) return {};
    const parsed = JSON.parse(raw) as unknown;
    return parsed && typeof parsed === "object" ? (parsed as SavedPrefs) : {};
  } catch {
    return {};
  }
}

function savePrefs(patch: SavedPrefs): void {
  try {
    const merged = { ...loadPrefs(), ...patch };
    window.localStorage?.setItem(PREFS_KEY, JSON.stringify(merged));
  } catch {
    // Ignore storage quota or restricted-environment errors.
  }
}

function formatTranscriptText(segments: Segment[], textView: TextView, showDrafts: boolean): string {
  let out = "";
  for (let i = 0; i < segments.length; i++) {
    const seg = segments[i];
    const part =
      textView === "raw"
        ? seg.raw
        : showDrafts && seg.tentative
          ? [seg.confirmed, seg.tentative].filter(Boolean).join(" ")
          : seg.confirmed;
    if (!part) continue;
    if (out) {
      out += joinBreak(segments[i - 1], seg) === "paragraph" ? "\n\n" : " ";
    }
    out += part;
  }
  return out;
}

function App() {
  const initialPrefs = useRef<SavedPrefs | null>(null);
  if (initialPrefs.current === null) {
    initialPrefs.current = loadPrefs();
  }
  const prefs = initialPrefs.current;

  const [theme, setTheme] = useState<Theme>(prefs.theme === "light" || prefs.theme === "dark" ? prefs.theme : "dark");
  const [mode, setMode] = useState<ViewMode>("full");
  const [settingsOpen, setSettingsOpen] = useState(true);
  const [model, setModel] = useState<Model>("whistle");
  const [language, setLanguage] = useState(
    typeof prefs.language === "string" && LANGUAGES.some((l) => l.code === prefs.language)
      ? prefs.language
      : "auto",
  );
  const [showDrafts, setShowDrafts] = useState(typeof prefs.showDrafts === "boolean" ? prefs.showDrafts : true);
  // Off keeps only "." and "?" in Whistle's text. On also keeps ",".
  const [allowCommas, setAllowCommas] = useState(typeof prefs.allowCommas === "boolean" ? prefs.allowCommas : false);
  // One name or term per line. Rust gets the list; the model gets it as keywords.
  const [personalTerms, setPersonalTerms] = useState(
    typeof prefs.personalTerms === "string" ? prefs.personalTerms : "",
  );
  const [destination, setDestination] = useState<Destination>(
    prefs.destination === "window" || prefs.destination === "active_app" ? prefs.destination : "active_app",
  );
  // Result of the last typing attempt: "typed", "skipped: ...", or "failed: ...".
  const [typingStatus, setTypingStatus] = useState("");
  const [textView, setTextView] = useState<TextView>("stabilized");

  // Live dictation state, driven by backend events.
  const [live, setLive] = useState(false);
  const [transcribing, setTranscribing] = useState(false);
  const [pendingJobs, setPendingJobs] = useState(0);
  const [liveInfo, setLiveInfo] = useState<LiveInfo | null>(null);
  const [level, setLevel] = useState(0);
  const [vad, setVad] = useState<VadState>("silence");
  const [ticks, setTicks] = useState<TickEvent[]>([]);
  const [segments, setSegments] = useState<Segment[]>([]);
  const sessionRef = useRef(0);
  const prevCapturingRef = useRef(false);
  // Captures start/stop intent on pointerdown so a stop_on_input mousedown stop
  // cannot flip `live` to false before mouseup/click and accidentally restart.
  const pointerActionRef = useRef<"start" | "stop" | null>(null);
  const startingRef = useRef(false);

  // File and fixture runs.
  const [busy, setBusy] = useState<"fixture" | "file" | "batch" | null>(null);

  // Debug audio tab: saved WAVs (or custom path audio) and their transcripts, keyed by path.
  const [tab, setTab] = useState<Tab>("live");
  const [debugFiles, setDebugFiles] = useState<DebugFile[]>([]);
  const [batchResults, setBatchResults] = useState<Record<string, BatchResult>>({});
  const [debugSourceInput, setDebugSourceInput] = useState("");
  const [activeDebugPath, setActiveDebugPath] = useState("");
  // Checked rows in the Debug audio tab, keyed by path.
  const [selectedDebug, setSelectedDebug] = useState<Record<string, boolean>>({});
  // Path of the audio that is playing, or empty.
  const [playingPath, setPlayingPath] = useState("");
  const audioRef = useRef<HTMLAudioElement | null>(null);
  const [copiedResults, setCopiedResults] = useState(false);
  const [copiedTranscript, setCopiedTranscript] = useState(false);
  const copyTimerRef = useRef<number | null>(null);
  const copyTranscriptTimerRef = useRef<number | null>(null);
  const termsTimerRef = useRef<number | null>(null);
  const batchCancelRef = useRef(false);
  const [result, setResult] = useState<TranscriptResult | null>(null);
  const [audioPath, setAudioPath] = useState("");

  const [error, setError] = useState("");
  // Set when F8 could not be registered. Empty when the shortcut works.
  const [hotkeyError, setHotkeyError] = useState("");
  const [xruns, setXruns] = useState(0);
  const [debugAudio, setDebugAudio] = useState<DebugConfig | null>(null);
  const [pill, setPill] = useState({ x: 0, y: 0 });
  const [dragOrigin, setDragOrigin] = useState<{ sx: number; sy: number; ox: number; oy: number } | null>(
    null,
  );

  const latest = ticks.length > 0 ? ticks[ticks.length - 1] : null;
  const lastDebugWav = [...ticks].reverse().find((t) => t.debug_wav !== "")?.debug_wav ?? "";
  const finishing = !live && transcribing;
  const status: Status = error
    ? "Error"
    : busy
      ? "Transcribing"
      : live
        ? vad === "silence"
          ? "VAD Silence"
          : vad === "speaking"
            ? "Speaking"
            : "Listening"
        : finishing
          ? "Finishing"
          : "Ready";

  function applyLiveState(st: LiveStateEvent) {
    if (!prevCapturingRef.current && st.capturing) {
      sessionRef.current += 1;
      setXruns(0);
      setError("");
      setTypingStatus("");
    }
    prevCapturingRef.current = st.capturing;
    setLive(st.capturing);
    setTranscribing(st.transcribing);
    setPendingJobs(st.pending_jobs);
    if (!st.capturing) setVad("silence");
  }
  const langLabel = language === "auto" ? "auto" : language;
  const audioName = audioPath ? (audioPath.split(/[\\/]/).pop() ?? audioPath) : "";

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      if (copyTranscriptTimerRef.current !== null) {
        window.clearTimeout(copyTranscriptTimerRef.current);
      }
      if (termsTimerRef.current !== null) {
        window.clearTimeout(termsTimerRef.current);
      }
    };
  }, []);

  // Backend events. Listeners stay registered for the life of the window.
  useEffect(() => {
    const unlisten = Promise.all([
      listen<TickEvent>("live-tick", (e) => {
        const t = e.payload;
        setTicks((prev) => [...prev.slice(-(MAX_TICKS - 1)), t]);
        setSegments((prev) => {
          const idx = prev.findIndex((s) => s.id === t.utterance);
          const seg: Segment = {
            id: t.utterance,
            confirmed: t.confirmed_text,
            tentative: t.tentative_text,
            raw: t.raw_text,
            start: t.utterance,
            speechEnd: t.speech_end_ms,
            session: idx === -1 ? sessionRef.current : prev[idx].session,
          };
          if (idx === -1) return [...prev, seg].slice(-MAX_SEGMENTS);
          const next = [...prev];
          next[idx] = seg;
          return next;
        });
      }),
      listen<{ rms_level: number; vad_state: VadState }>("live-level", (e) => {
        setLevel(e.payload.rms_level);
        setVad(e.payload.vad_state);
      }),
      listen<LiveStateEvent>("live-state", (e) => {
        applyLiveState(e.payload);
      }),
      listen<LiveInfo>("live-info", (e) => setLiveInfo(e.payload)),
      listen<string>("live-error", (e) => setError(e.payload)),
      listen<{ total: number }>("live-xrun", (e) => setXruns(e.payload.total)),
      listen<string>("live-typing", (e) => setTypingStatus(e.payload)),
    ]);
    return () => {
      unlisten.then((fns) => fns.forEach((f) => f()));
    };
  }, []);

  // Reads backend defaults once at startup, applying any saved localStorage preferences.
  useEffect(() => {
    const saved = initialPrefs.current ?? {};
    invoke<DebugConfig>("live_debug_config")
      .then((cfg) => {
        if (typeof saved.debugAudioEnabled === "boolean" && saved.debugAudioEnabled !== cfg.enabled) {
          void invoke("live_set_debug_audio", { enabled: saved.debugAudioEnabled }).catch(() => {});
          setDebugAudio({ ...cfg, enabled: saved.debugAudioEnabled });
        } else {
          setDebugAudio(cfg);
        }
      })
      .catch((err) => setError(errorText(err)));

    if (saved.destination === "window" || saved.destination === "active_app") {
      void invoke("live_set_inject", { enabled: saved.destination === "active_app" }).catch((err) =>
        setError(errorText(err)),
      );
    } else {
      invoke<boolean>("live_inject_config")
        .then((on) => setDestination(on ? "active_app" : "window"))
        .catch((err) => setError(errorText(err)));
    }

    invoke<string | null>("hotkey_error")
      .then((msg) => setHotkeyError(msg ?? ""))
      .catch((err) => setError(errorText(err)));

    if (typeof saved.allowCommas === "boolean") {
      void invoke("live_set_commas", { enabled: saved.allowCommas }).catch((err) => setError(errorText(err)));
    } else {
      invoke<boolean>("live_commas_config")
        .then(setAllowCommas)
        .catch((err) => setError(errorText(err)));
    }

    if (typeof saved.personalTerms === "string") {
      void invoke("live_set_terms", { terms: termsFromText(saved.personalTerms) }).catch((err) =>
        setError(errorText(err)),
      );
    } else {
      invoke<string[]>("live_terms_config")
        .then((terms) => setPersonalTerms(terms.join("\n")))
        .catch((err) => setError(errorText(err)));
    }

    if (typeof saved.language === "string" && LANGUAGES.some((l) => l.code === saved.language)) {
      void invoke("live_set_language", {
        language: saved.language === "auto" ? null : saved.language,
      }).catch((err) => setError(errorText(err)));
    } else {
      invoke<string | null>("live_language_config")
        .then((lang) => setLanguage(lang ?? "auto"))
        .catch((err) => setError(errorText(err)));
    }

    invoke<LiveStateEvent>("live_status")
      .then(applyLiveState)
      .catch((err) => setError(errorText(err)));
  }, []);

  function chooseTheme(next: Theme) {
    setTheme(next);
    savePrefs({ theme: next });
  }

  function toggleDrafts() {
    setShowDrafts((v) => {
      const next = !v;
      savePrefs({ showDrafts: next });
      return next;
    });
  }

  async function chooseLanguage(value: string) {
    setLanguage(value);
    savePrefs({ language: value });
    try {
      await invoke("live_set_language", {
        language: value === "auto" ? null : value,
      });
    } catch (err) {
      setError(errorText(err));
    }
  }

  async function chooseDestination(value: Destination) {
    try {
      await invoke("live_set_inject", { enabled: value === "active_app" });
      setDestination(value);
      savePrefs({ destination: value });
    } catch (err) {
      setError(errorText(err));
    }
  }

  // Saves each edit, then sends the list to Rust after a short pause so typing stays smooth.
  function changeTerms(text: string) {
    setPersonalTerms(text);
    savePrefs({ personalTerms: text });
    if (termsTimerRef.current !== null) {
      window.clearTimeout(termsTimerRef.current);
    }
    termsTimerRef.current = window.setTimeout(() => {
      termsTimerRef.current = null;
      void invoke("live_set_terms", { terms: termsFromText(text) }).catch((err) => setError(errorText(err)));
    }, 400);
  }

  async function setCommas(enabled: boolean) {
    try {
      await invoke("live_set_commas", { enabled });
      setAllowCommas(enabled);
      savePrefs({ allowCommas: enabled });
    } catch (err) {
      setError(errorText(err));
    }
  }

  async function setDebugEnabled(enabled: boolean) {
    try {
      await invoke("live_set_debug_audio", { enabled });
      setDebugAudio((prev) => (prev ? { ...prev, enabled } : prev));
      savePrefs({ debugAudioEnabled: enabled });
    } catch (err) {
      setError(errorText(err));
    }
  }

  // F8 is a global shortcut handled in Rust, so it also works from other apps. Alt+Shift+D switches Full and Floating.
  useEffect(() => {
    function onKeyDown(e: globalThis.KeyboardEvent) {
      if (e.altKey && e.shiftKey && e.code === "KeyD") {
        e.preventDefault();
        setMode((m) => (m === "full" ? "floating" : "full"));
      }
    }
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, []);

  async function toggleLive() {
    const action = pointerActionRef.current ?? (live ? "stop" : "start");
    pointerActionRef.current = null;
    setError("");
    if (action === "stop") {
      try {
        await invoke("live_stop");
        const st = await invoke<LiveStateEvent>("live_status");
        applyLiveState(st);
      } catch (err) {
        setError(errorText(err));
      }
      return;
    }
    if (busy || finishing || startingRef.current) return;
    startingRef.current = true;
    try {
      const info = await invoke<LiveInfo>("live_start", {
        language: language === "auto" ? null : language,
      });
      setLiveInfo(info);
    } catch (err) {
      setError(errorText(err));
    } finally {
      startingRef.current = false;
    }
  }

  async function cancelFinishing() {
    setError("");
    try {
      await invoke("live_cancel");
      const st = await invoke<LiveStateEvent>("live_status");
      applyLiveState(st);
    } catch (err) {
      setError(errorText(err));
    }
  }

  // Shared by the fixture and file runs. Preserves existing transcript segments and keeps raw runner output.
  async function runFile(source: "fixture" | "file", request: () => Promise<TranscriptResult>) {
    setBusy(source);
    setError("");
    try {
      const r = await request();
      setResult(r);
      const now = Date.now();
      sessionRef.current += 1;
      const segSession = sessionRef.current;
      setSegments((prev) =>
        [
          ...prev,
          {
            id: now,
            confirmed: r.text,
            tentative: "",
            raw: r.runner_text ?? r.text,
            start: now,
            speechEnd: now,
            session: segSession,
          },
        ].slice(-MAX_SEGMENTS),
      );
    } catch (err) {
      setError(errorText(err));
    } finally {
      setBusy(null);
    }
  }

  function testFixture() {
    return runFile("fixture", () => invoke<TranscriptResult>("transcribe_fixture"));
  }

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
      setError(`Could not open the file picker: ${errorText(err)}`);
      return;
    }
    if (typeof picked !== "string") return;
    setAudioPath(picked);
    await runFile("file", () =>
      invoke<TranscriptResult>("transcribe_audio_file", {
        path: picked,
        language: language === "auto" ? null : language,
      }),
    );
  }

  async function refreshDebugFiles(pathOverride?: string) {
    const target = (pathOverride !== undefined ? pathOverride : activeDebugPath).trim();
    setError("");
    try {
      stopAudio();
      const files = await invoke<DebugFile[]>("live_debug_files", {
        path: target === "" ? null : target,
      });
      setDebugFiles(files);
      // Drop checks for files that are no longer listed.
      setSelectedDebug((prev) => {
        const next: Record<string, boolean> = {};
        for (const f of files) if (prev[f.path]) next[f.path] = true;
        return next;
      });
    } catch (err) {
      setDebugFiles([]);
      setError(errorText(err));
    }
  }

  async function applyDebugPath(rawPath: string) {
    const cleaned = rawPath.trim().replace(/^"+|"+$/g, "").trim();
    setDebugSourceInput(cleaned);
    setActiveDebugPath(cleaned);
    setCopiedResults(false);
    await refreshDebugFiles(cleaned);
  }

  async function pickDebugFolder() {
    let picked: string | null;
    try {
      picked = await open({
        multiple: false,
        directory: true,
      });
    } catch (err) {
      setError(`Could not open the folder picker: ${errorText(err)}`);
      return;
    }
    if (typeof picked !== "string") return;
    await applyDebugPath(picked);
  }

  async function pickDebugFile() {
    let picked: string | null;
    try {
      picked = await open({
        multiple: false,
        directory: false,
        filters: [
          {
            name: "Audio files",
            extensions: ["wav", "mp3", "m4a", "ogg", "opus", "flac", "aac", "wma", "webm"],
          },
          { name: "All files", extensions: ["*"] },
        ],
      });
    } catch (err) {
      setError(`Could not open the file picker: ${errorText(err)}`);
      return;
    }
    if (typeof picked !== "string") return;
    await applyDebugPath(picked);
  }

  // Transcribes the given files one after another with the current language. A failure fills that row only.
  async function transcribeFiles(files: DebugFile[]) {
    if (files.length === 0) return;
    batchCancelRef.current = false;
    setBusy("batch");
    setError("");
    setCopiedResults(false);
    setBatchResults((prev) => {
      const next = { ...prev };
      for (const f of files) delete next[f.path];
      return next;
    });
    for (const f of files) {
      if (batchCancelRef.current) break;
      setBatchResults((prev) => ({
        ...prev,
        [f.path]: { text: "...", confidence: null, low: [] },
      }));
      let result: BatchResult;
      try {
        const r = await invoke<TranscriptResult>("transcribe_audio_file", {
          path: f.path,
          language: language === "auto" ? null : language,
        });
        result = { text: r.text || "(empty)", ...scoreWords(r.words) };
      } catch (err) {
        result = {
          text: batchCancelRef.current ? "Cancelled" : `Error: ${errorText(err)}`,
          confidence: null,
          low: [],
        };
      }
      setBatchResults((prev) => ({ ...prev, [f.path]: result }));
      if (batchCancelRef.current) break;
    }
    batchCancelRef.current = false;
    setBusy(null);
  }

  function transcribeAll() {
    return transcribeFiles(debugFiles);
  }

  function transcribeSelected() {
    return transcribeFiles(debugFiles.filter((f) => selectedDebug[f.path]));
  }

  function cancelBatch() {
    batchCancelRef.current = true;
    void invoke("cancel_file_transcription").catch(() => {});
  }

  function stopAudio() {
    const el = audioRef.current;
    if (el) {
      el.pause();
      el.removeAttribute("src");
      el.load();
    }
    setPlayingPath("");
  }

  function togglePlayFile(f: DebugFile) {
    if (playingPath === f.path) {
      stopAudio();
      return;
    }
    stopAudio();
    const el = audioRef.current;
    if (!el) return;
    setError("");
    // The asset protocol serves the file to the webview without copying it.
    el.src = convertFileSrc(f.path);
    setPlayingPath(f.path);
    void el.play().catch((err) => {
      setPlayingPath("");
      setError(`Could not play ${f.name}: ${errorText(err)}`);
    });
  }

  function toggleDebugSelected(path: string) {
    setSelectedDebug((prev) => {
      const next = { ...prev };
      if (next[path]) delete next[path];
      else next[path] = true;
      return next;
    });
  }

  function toggleSelectAllDebug() {
    const allSelected = debugFiles.length > 0 && debugFiles.every((f) => selectedDebug[f.path]);
    if (allSelected) {
      setSelectedDebug({});
      return;
    }
    const next: Record<string, boolean> = {};
    for (const f of debugFiles) next[f.path] = true;
    setSelectedDebug(next);
  }

  async function clearSavedDebugAudio() {
    setError("");
    try {
      await invoke<number>("live_clear_debug_audio");
      setBatchResults({});
      setCopiedResults(false);
      await refreshDebugFiles("");
    } catch (err) {
      setError(errorText(err));
    }
  }

  async function copyLiveTranscript() {
    const text = formatTranscriptText(segments, textView, showDrafts);
    if (!text) return;
    try {
      await copyTextToClipboard(text);
      setCopiedTranscript(true);
      if (copyTranscriptTimerRef.current !== null) {
        window.clearTimeout(copyTranscriptTimerRef.current);
      }
      copyTranscriptTimerRef.current = window.setTimeout(() => {
        setCopiedTranscript(false);
        copyTranscriptTimerRef.current = null;
      }, 2000);
    } catch (err) {
      setError(`Could not copy transcript: ${errorText(err)}`);
    }
  }

  async function copyDebugResults() {
    const sourceDir = activeDebugPath || debugAudio?.dir || "";
    const text = formatDebugResultsForAI(debugFiles, batchResults, langLabel, sourceDir);
    try {
      await copyTextToClipboard(text);
      setCopiedResults(true);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => {
        setCopiedResults(false);
        copyTimerRef.current = null;
      }, 2000);
    } catch (err) {
      setError(`Could not copy results: ${errorText(err)}`);
    }
  }

  function clearAll() {
    setSegments([]);
    setTicks([]);
    setResult(null);
    setError("");
    setTypingStatus("");
    setXruns(0);
    setCopiedTranscript(false);
  }

  function startDrag(e: ReactPointerEvent<HTMLDivElement>) {
    e.currentTarget.setPointerCapture(e.pointerId);
    setDragOrigin({ sx: e.clientX, sy: e.clientY, ox: pill.x, oy: pill.y });
  }

  function moveDrag(e: ReactPointerEvent<HTMLDivElement>) {
    if (!dragOrigin) return;
    setPill({ x: dragOrigin.ox + e.clientX - dragOrigin.sx, y: dragOrigin.oy + e.clientY - dragOrigin.sy });
  }

  function endDrag() {
    setDragOrigin(null);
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
    : live
      ? "Listening. Speak, and text appears every 2 seconds."
      : finishing
        ? "Finishing transcription of trailing speech..."
        : "Press Start live dictation, or run a file or the fixture.";

  const controlsLocked = live || finishing || busy !== null;

  if (mode === "floating") {
    const last = segments[segments.length - 1];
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
          <span className="vad" data-state={live ? vad : "off"}>
            {live ? `VAD: ${vad}` : finishing ? "Finishing..." : "Off"}
          </span>
          <div className="pill-text" title={error || undefined}>
            {error ? (
              <span className="pill-error" role="alert">
                {error}
              </span>
            ) : last ? (
              textView === "raw" ? (
                last.raw
              ) : (
                <>
                  {last.confirmed}
                  {showDrafts && last.tentative && (
                    <>
                      {last.confirmed ? " " : ""}
                      <span className="draft">{last.tentative}</span>
                    </>
                  )}
                </>
              )
            ) : (
              finishing ? "Finishing transcription..." : "Waiting for speech"
            )}
          </div>
          <button
            type="button"
            className="btn"
            onPointerDown={() => {
              pointerActionRef.current = live ? "stop" : "start";
            }}
            onPointerCancel={() => {
              pointerActionRef.current = null;
            }}
            onKeyDown={() => {
              pointerActionRef.current = null;
            }}
            onClick={() => void toggleLive()}
            disabled={finishing || (busy !== null && !live)}
          >
            {live ? "Stop" : finishing ? "Finishing..." : "Start"}
          </button>
          {finishing && (
            <button type="button" className="btn btn-ghost" onClick={() => void cancelFinishing()}>
              Cancel
            </button>
          )}
          <button type="button" className="btn btn-ghost" onClick={() => setMode("full")}>
            Expand
          </button>
          <button
            type="button"
            className="btn btn-ghost"
            onClick={() => void invoke("hide_main_window")}
          >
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
          <Segmented
            label="View"
            options={[
              { value: "live" as Tab, label: "Dictation" },
              { value: "debug" as Tab, label: "Debug audio" },
            ]}
            value={tab}
            onChange={(t) => {
              setTab(t);
              if (t === "debug") void refreshDebugFiles();
            }}
          />
          <Segmented label="Interface mode" options={MODE_OPTIONS} value={mode} onChange={setMode} />
          <Segmented label="Theme" options={THEME_OPTIONS} value={theme} onChange={chooseTheme} />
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
        <main className="main-col" hidden={tab !== "live"} style={tab === "live" ? undefined : { display: "none" }}>
          <div className="canvas-head">
            <span>
              Live transcript | {langLabel}
              {(live || finishing) &&
                destination === "active_app" &&
                (typingStatus.startsWith("skipped")
                  ? " | paused: this window has focus"
                  : " | typing into the focused app")}
            </span>
            <span className="row-wrap">
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => void copyLiveTranscript()}
                disabled={segments.length === 0}
              >
                {copiedTranscript ? "Copied!" : "Copy"}
              </button>
              <button type="button" className="btn btn-ghost" onClick={clearAll} disabled={controlsLocked}>
                Clear
              </button>
            </span>
          </div>

          {error && (
            <p className="error" role="alert">
              {error}
            </p>
          )}
          {finishing && !error && (
            <p className="notice" role="status">
              Finishing transcription... Mic stopped; draining {pendingJobs}{" "}
              {pendingJobs === 1 ? "decode job" : "decode jobs"} to confirm trailing words.
            </p>
          )}
          {typingStatus.startsWith("failed") && !error && (
            <p className="notice" role="status">
              Typing failed: {typingStatus.slice("failed: ".length)}
            </p>
          )}
          {xruns > 0 && !error && (
            <p className="notice" role="status">
              Audio buffer glitches: {xruns}. Dictation continues. Only fatal errors stop it.
            </p>
          )}
          {hotkeyError && (
            <p className="notice" role="status">
              {hotkeyError}
            </p>
          )}

          <div className="canvas">
            {segments.length === 0 ? (
              <p className="placeholder">{placeholder}</p>
            ) : (
              <p className="transcript">
                {segments.map((seg, i) => (
                  <Fragment key={seg.id}>
                    {i > 0 &&
                      (joinBreak(segments[i - 1], seg) === "paragraph" ? (
                        <>
                          <br />
                          <br />
                        </>
                      ) : (
                        " "
                      ))}
                    {textView === "raw" ? (
                      seg.raw
                    ) : (
                      <>
                        {seg.confirmed}
                        {showDrafts && seg.tentative && (
                          <>
                            {seg.confirmed ? " " : ""}
                            <span className="draft">{seg.tentative}</span>
                          </>
                        )}
                      </>
                    )}
                  </Fragment>
                ))}
                {live && <span className="caret" aria-hidden="true" />}
              </p>
            )}
          </div>

          <div className="telemetry" aria-label="Telemetry">
            <span>
              Input <strong>{liveInfo ? `${liveInfo.input_rate} Hz to 16000 Hz` : "-"}</strong>
            </span>
            <span title="Last speech to text in the target app">
              End to end <strong>{latest ? `${latest.e2e_ms} ms` : "-"}</strong>
            </span>
            <span>
              Last tick <strong>{latest ? `${latest.process_ms} ms` : "-"}</strong>
            </span>
            <span>
              TTFT <strong>{latest ? `${latest.ttft_ms.toFixed(0)} ms` : "-"}</strong>
            </span>
            <span>
              Decode <strong>{latest ? `${latest.decode_tps.toFixed(1)} tok/s` : "-"}</strong>
            </span>
            <span>
              Buffer <strong>{liveInfo ? liveInfo.buffer : "-"}</strong>
            </span>
            <span>
              Language <strong>{langLabel}</strong>
            </span>
          </div>

          <div className="actionbar">
            <button
              type="button"
              className={live ? "btn" : "btn btn-primary"}
              onPointerDown={() => {
                pointerActionRef.current = live ? "stop" : "start";
              }}
              onPointerCancel={() => {
                pointerActionRef.current = null;
              }}
              onKeyDown={() => {
                pointerActionRef.current = null;
              }}
              onClick={() => void toggleLive()}
              disabled={busy !== null || finishing}
            >
              {live ? "Stop live dictation" : finishing ? "Finishing transcription..." : "Start live dictation"}
            </button>
            {finishing && (
              <button type="button" className="btn btn-ghost" onClick={() => void cancelFinishing()}>
                Cancel
              </button>
            )}
            <button type="button" className="btn" onClick={testFixture} disabled={controlsLocked}>
              {busy === "fixture" ? "Transcribing..." : "Test Whistle Fixture"}
            </button>
            <button type="button" className="btn" onClick={() => void pickAudioFile()} disabled={controlsLocked}>
              {busy === "file" ? "Transcribing..." : "Transcribe Audio File..."}
            </button>
            {audioName && (
              <span className="file" title={audioPath}>
                {audioName}
              </span>
            )}
            <div className="mic" title={liveInfo?.device ?? "Default microphone"}>
              <span className="muted">Mic</span>
              <meter
                min={0}
                max={100}
                value={Math.min(100, Math.round(level * 400))}
                aria-label="Microphone level"
              />
            </div>
            <span className="vad" data-state={live ? vad : "off"}>
              {live ? `VAD: ${vad}` : "VAD: off"}
            </span>
            <span className="hint">
              <kbd>F8</kbd> start or stop, from any app
            </span>
          </div>

          <details className="inspector">
            <summary>Pipeline stage inspector</summary>
            <div className="inspector-body">
              <Segmented
                label="Text view"
                options={TEXT_VIEW_OPTIONS}
                value={textView}
                onChange={setTextView}
              />

              <div className="stages">
                <dl>
                  <dt>Audio / VAD</dt>
                  <dd>sample_rate {latest ? latest.sample_rate : "-"} Hz</dd>
                  <dd>rms_level {latest ? latest.rms_level.toFixed(4) : "-"}</dd>
                  <dd>vad_state {latest ? latest.vad_state : "-"}</dd>
                  <dd>window_sec {latest ? latest.window_sec.toFixed(2) : "-"}</dd>
                  <dd>xruns {latest ? latest.xruns : "-"}</dd>
                  <dd className="wrap">debug_wav {lastDebugWav || "-"}</dd>
                </dl>
                <dl>
                  <dt>Runner / model</dt>
                  <dd>e2e_ms {latest ? latest.e2e_ms : "-"}</dd>
                  <dd>process_ms {latest ? latest.process_ms : "-"}</dd>
                  <dd>queued_ticks {latest ? latest.queued_ticks : "-"}</dd>
                  <dd>ttft_ms {latest ? latest.ttft_ms.toFixed(0) : "-"}</dd>
                  <dd>decode_tps {latest ? latest.decode_tps.toFixed(1) : "-"}</dd>
                </dl>
                <dl>
                  <dt>LocalAgreement-2</dt>
                  <dd>lcp_len {latest ? latest.lcp_len : "-"}</dd>
                  <dd>anchor_method {latest ? latest.anchor_method : "-"}</dd>
                  <dd>anchor_offset {latest ? latest.anchor_offset : "-"}</dd>
                  <dd>committed_count {latest ? latest.committed_count : "-"}</dd>
                  <dd>committed_new {latest ? latest.committed_new : "-"}</dd>
                  <dd>tentative_count {latest ? latest.tentative_count : "-"}</dd>
                  <dd>final_flush {latest ? String(latest.final_flush) : "-"}</dd>
                </dl>
              </div>

              <div className="tick-log" role="region" aria-label="Recent ticks">
                {ticks.length === 0 ? (
                  <p className="muted">No ticks yet. Start live dictation and speak.</p>
                ) : (
                  <table>
                    <thead>
                      <tr>
                        <th scope="col">Tick</th>
                        <th scope="col">Utt</th>
                        <th scope="col">VAD</th>
                        <th scope="col">Process</th>
                        <th scope="col">E2E</th>
                        <th scope="col">Queued</th>
                        <th scope="col">Anchor</th>
                        <th scope="col">LCP</th>
                        <th scope="col">+Commit</th>
                        <th scope="col">Tent.</th>
                        <th scope="col">Final</th>
                        <th scope="col">Text</th>
                      </tr>
                    </thead>
                    <tbody>
                      {[...ticks]
                        .reverse()
                        .slice(0, 20)
                        .map((t) => (
                          <tr key={`${t.utterance}-${t.tick}`}>
                            <td>{t.tick}</td>
                            <td>{t.utterance}</td>
                            <td>{t.vad_state}</td>
                            <td>{t.process_ms}</td>
                            <td>{t.e2e_ms}</td>
                            <td>{t.queued_ticks}</td>
                            <td>{t.anchor_method}@{t.anchor_offset}</td>
                            <td>{t.lcp_len}</td>
                            <td>{t.committed_new}</td>
                            <td>{t.tentative_count}</td>
                            <td>{t.final_flush ? "yes" : "no"}</td>
                            <td className="tick-text">
                              {textView === "raw"
                                ? t.raw_text
                                : [t.confirmed_text, t.tentative_text].filter(Boolean).join(" ")}
                            </td>
                          </tr>
                        ))}
                    </tbody>
                  </table>
                )}
              </div>
            </div>
          </details>

          <details className="diagnostics">
            <summary>Last file or fixture run</summary>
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
              <p className="muted">Run Test Whistle Fixture or a file to see the raw runner output.</p>
            )}
          </details>
        </main>

        {tab === "debug" && (() => {
          const hasBatchResults = debugFiles.some((f) => {
            const r = batchResults[f.path];
            return Boolean(r && r.text && r.text !== "...");
          });
          const selectedCount = debugFiles.filter((f) => selectedDebug[f.path]).length;
          const allSelected = debugFiles.length > 0 && selectedCount === debugFiles.length;
          return (
          <main className="main-col">
            <div className="canvas-head">
              <span>
                Debug audio | {debugFiles.length} {debugFiles.length === 1 ? "file" : "files"} | {langLabel}
                {activeDebugPath ? " | custom path" : ""}
              </span>
              <span className="row-wrap">
                <button type="button" className="btn btn-ghost" onClick={() => void refreshDebugFiles()} disabled={busy !== null}>
                  Refresh
                </button>
                {!activeDebugPath && debugFiles.length > 0 && (
                  <button
                    type="button"
                    className="btn btn-ghost"
                    onClick={() => void clearSavedDebugAudio()}
                    disabled={controlsLocked}
                  >
                    Clear saved
                  </button>
                )}
                <button
                  type="button"
                  className="btn"
                  onClick={() => void copyDebugResults()}
                  disabled={!hasBatchResults}
                  title="Copy file names, lengths, and transcriptions to paste into an AI model"
                >
                  {copiedResults ? "Copied!" : "Copy results"}
                </button>
                {busy === "batch" && (
                  <button type="button" className="btn btn-ghost" onClick={cancelBatch}>
                    Cancel
                  </button>
                )}
                <button
                  type="button"
                  className="btn"
                  onClick={() => void transcribeSelected()}
                  disabled={controlsLocked || selectedCount === 0}
                  title="Transcribe only the checked files"
                >
                  {busy === "batch" ? "Transcribing..." : `Transcribe selected (${selectedCount})`}
                </button>
                <button
                  type="button"
                  className="btn btn-primary"
                  onClick={() => void transcribeAll()}
                  disabled={controlsLocked || debugFiles.length === 0}
                >
                  {busy === "batch" ? "Transcribing..." : "Transcribe all"}
                </button>
              </span>
            </div>
            <div className="path-bar">
              <input
                type="text"
                className="path-input"
                value={debugSourceInput}
                onChange={(e) => setDebugSourceInput(e.target.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter" && busy === null) {
                    void applyDebugPath(debugSourceInput);
                  }
                }}
                placeholder={
                  debugAudio?.dir
                    ? `Default: ${debugAudio.dir} (or paste any folder / audio file path)`
                    : "Paste any folder or audio file path"
                }
                aria-label="Audio folder or file path"
                disabled={busy !== null}
              />
              <button
                type="button"
                className="btn"
                onClick={() => void applyDebugPath(debugSourceInput)}
                disabled={busy !== null}
              >
                Load
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => void pickDebugFolder()}
                disabled={busy !== null}
              >
                Folder...
              </button>
              <button
                type="button"
                className="btn"
                onClick={() => void pickDebugFile()}
                disabled={busy !== null}
              >
                File...
              </button>
              {(activeDebugPath !== "" || debugSourceInput !== "") && (
                <button
                  type="button"
                  className="btn btn-ghost"
                  onClick={() => void applyDebugPath("")}
                  disabled={busy !== null}
                >
                  Default
                </button>
              )}
            </div>
            {live && (
              <p className="notice" role="status">
                Stop live dictation to transcribe. Both would compete for the CPU.
              </p>
            )}
            {error && (
              <p className="error" role="alert">
                {error}
              </p>
            )}
            <div className="tick-log" style={{ maxHeight: "none" }} role="region" aria-label="Saved debug audio">
              {debugFiles.length === 0 ? (
                <p className="muted" style={{ padding: "12px" }}>
                  {activeDebugPath
                    ? `No audio files found at: ${activeDebugPath}`
                    : `No saved audio yet. Turn on Save debug audio in Settings and dictate. Folder: ${debugAudio?.dir ?? "-"}`}
                </p>
              ) : (
                <table>
                  <thead>
                    <tr>
                      <th scope="col" className="col-pick">
                        <input
                          type="checkbox"
                          aria-label="Select all files"
                          checked={allSelected}
                          onChange={toggleSelectAllDebug}
                        />
                      </th>
                      <th scope="col" className="col-play">
                        Play
                      </th>
                      <th scope="col">File</th>
                      <th scope="col">Sec</th>
                      <th scope="col" className="col-conf">
                        Conf.
                      </th>
                      <th scope="col">Result</th>
                    </tr>
                  </thead>
                  <tbody>
                    {debugFiles.map((f) => (
                      <tr key={f.path} data-playing={playingPath === f.path}>
                        <td className="col-pick">
                          <input
                            type="checkbox"
                            aria-label={`Select ${f.name}`}
                            checked={Boolean(selectedDebug[f.path])}
                            onChange={() => toggleDebugSelected(f.path)}
                          />
                        </td>
                        <td className="col-play">
                          <button
                            type="button"
                            className="play-btn"
                            aria-pressed={playingPath === f.path}
                            title={playingPath === f.path ? `Stop ${f.name}` : `Play ${f.name}`}
                            onClick={() => togglePlayFile(f)}
                          >
                            {playingPath === f.path ? "Stop" : "Play"}
                          </button>
                        </td>
                        <td>{f.name}</td>
                        <td>{f.seconds.toFixed(1)}</td>
                        <td className="col-conf">
                          <ConfidenceCell result={batchResults[f.path]} />
                        </td>
                        <td className="tick-text">{batchResults[f.path]?.text ?? ""}</td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              )}
            </div>
            <audio ref={audioRef} onEnded={stopAudio} hidden />
          </main>
          );
        })()}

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
              <p className="muted">Live dictation and the fixture always run whistle.cact.</p>
            </div>

            <div className="group">
              <label className="label" htmlFor="lang">
                Language
              </label>
              <select
                id="lang"
                value={language}
                onChange={(e) => void chooseLanguage(e.target.value)}
                disabled={live || finishing}
              >
                {LANGUAGES.map((l) => (
                  <option key={l.code} value={l.code}>
                    {l.code === "auto" ? l.name : `${l.name} (${l.code})`}
                  </option>
                ))}
              </select>
              <p className="muted">
                Applies when a session starts. Auto-detect lets Whistle pick the language.
              </p>
            </div>

            <div className="group">
              <label className="label" htmlFor="terms">
                Names and terms
              </label>
              <textarea
                id="terms"
                className="terms"
                rows={4}
                spellCheck={false}
                value={personalTerms}
                placeholder={"One per line, for example:\nWispr Flow\nJan de Vries\nKubernetes"}
                onChange={(e) => changeTerms(e.target.value)}
              />
              <p className="muted">
                Whistle gets these words to spell them right. The text also uses the spelling you
                type here.
              </p>
            </div>

            <div className="group row-between">
              <div>
                <div className="label" id="drafts-label">
                  Show tentative words
                </div>
                <div className="muted">Unconfirmed words in italics</div>
              </div>
              <button
                type="button"
                role="switch"
                className="switch"
                aria-checked={showDrafts}
                aria-labelledby="drafts-label"
                onClick={toggleDrafts}
              />
            </div>

            <div className="group row-between">
              <div>
                <div className="label" id="commas-label">
                  Keep commas
                </div>
                <div className="muted">Off keeps only . and ? in the text</div>
              </div>
              <button
                type="button"
                role="switch"
                className="switch"
                aria-checked={allowCommas}
                aria-labelledby="commas-label"
                onClick={() => void setCommas(!allowCommas)}
              />
            </div>

            <div className="group">
              <label className="label" htmlFor="dest">
                Text destination
              </label>
              <select
                id="dest"
                value={destination}
                onChange={(e) => void chooseDestination(e.target.value as Destination)}
              >
                {DESTINATIONS.map((d) => (
                  <option key={d.value} value={d.value}>
                    {d.label}
                  </option>
                ))}
              </select>
              <p className="muted">
                Confirmed words are typed into the focused app. Nothing is typed while this window
                has focus, so click into the target app first.
              </p>
            </div>
            <div className="group row-between">
              <div>
                <div className="label" id="debug-label">
                  Save debug audio
                </div>
                <div className="muted">Final window of each utterance as a WAV. See the Debug audio tab.</div>
              </div>
              <button
                type="button"
                role="switch"
                className="switch"
                aria-checked={debugAudio?.enabled ?? false}
                aria-labelledby="debug-label"
                disabled={debugAudio === null}
                onClick={() => void setDebugEnabled(!(debugAudio?.enabled ?? false))}
              />
            </div>
            {debugAudio && <p className="muted wrap">Folder: {debugAudio.dir}</p>}
          </aside>
        )}
      </div>
    </div>
  );
}

export default App;
