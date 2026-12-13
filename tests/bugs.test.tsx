import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import fs from "node:fs";
import path from "node:path";
import React, { act } from "react";
import { createRoot, type Root } from "react-dom/client";
import { transform } from "lightningcss";

// Minimal DOM shim for React 19 createRoot in Bun without extra dependencies.
type Listener = (e: unknown) => void;

class MockNode {
  nodeType: number;
  parentNode: MockNode | null = null;
  childNodes: MockNode[] = [];
  ownerDocument: MockDocument | null = null;
  private _textContent = "";

  constructor(nodeType: number, ownerDocument: MockDocument | null) {
    this.nodeType = nodeType;
    this.ownerDocument = ownerDocument;
  }

  get firstChild(): MockNode | null {
    return this.childNodes[0] ?? null;
  }

  get nextSibling(): MockNode | null {
    if (!this.parentNode) return null;
    const idx = this.parentNode.childNodes.indexOf(this);
    return idx >= 0 ? (this.parentNode.childNodes[idx + 1] ?? null) : null;
  }

  get textContent(): string {
    if (this.nodeType === 3) return this._textContent;
    return this.childNodes.map((c) => c.textContent).join("");
  }

  set textContent(v: string) {
    if (this.nodeType === 3) {
      this._textContent = String(v);
    } else {
      this.childNodes = [];
      if (v !== "") {
        this.appendChild(new MockText(String(v), this.ownerDocument));
      }
    }
  }

  appendChild<T extends MockNode>(child: T): T {
    if (child.parentNode) child.parentNode.removeChild(child);
    child.parentNode = this;
    this.childNodes.push(child);
    return child;
  }

  insertBefore<T extends MockNode>(newNode: T, refNode: MockNode | null): T {
    if (!refNode) return this.appendChild(newNode);
    if (newNode.parentNode) newNode.parentNode.removeChild(newNode);
    const idx = this.childNodes.indexOf(refNode);
    if (idx === -1) return this.appendChild(newNode);
    newNode.parentNode = this;
    this.childNodes.splice(idx, 0, newNode);
    return newNode;
  }

  removeChild<T extends MockNode>(child: T): T {
    const idx = this.childNodes.indexOf(child);
    if (idx >= 0) {
      this.childNodes.splice(idx, 1);
      child.parentNode = null;
    }
    return child;
  }
}

class MockText extends MockNode {
  constructor(text: string, doc: MockDocument | null) {
    super(3, doc);
    this.textContent = text;
  }
  set nodeValue(v: string) {
    this.textContent = String(v);
  }
  get nodeValue(): string {
    return this.textContent;
  }
}

class MockElement extends MockNode {
  tagName: string;
  attributes: Record<string, string> = {};
  style: Record<string, string> = {};
  listeners: Record<string, Listener[]> = {};
  private _value = "";
  disabled = false;
  checked = false;
  selected = false;
  defaultSelected = false;
  hidden = false;
  tabIndex = 0;

  constructor(tag: string, doc: MockDocument | null) {
    super(1, doc);
    this.tagName = tag.toUpperCase();
  }

  get nodeName(): string {
    return this.tagName;
  }

  get value(): string {
    return this._value;
  }

  set value(v: string) {
    this._value = String(v);
    if (this.tagName === "SELECT") {
      for (const opt of this.options) {
        opt.selected = opt.value === this._value;
      }
    }
  }

  get length(): number {
    return this.childNodes.length;
  }

  get options(): MockElement[] {
    return this.childNodes.filter((c): c is MockElement => c instanceof MockElement);
  }

  get className(): string {
    return this.attributes.class ?? "";
  }
  set className(v: string) {
    this.attributes.class = v;
  }

  setAttribute(name: string, val: string) {
    this.attributes[name] = String(val);
    if (name === "value") this.value = String(val);
  }
  getAttribute(name: string): string | null {
    return name in this.attributes ? this.attributes[name] : null;
  }
  removeAttribute(name: string) {
    delete this.attributes[name];
  }
  hasAttribute(name: string): boolean {
    return name in this.attributes;
  }

  addEventListener(type: string, fn: Listener) {
    (this.listeners[type] ??= []).push(fn);
  }
  removeEventListener(type: string, fn: Listener) {
    const list = this.listeners[type];
    if (list) this.listeners[type] = list.filter((f) => f !== fn);
  }
  dispatchEvent(ev: {
    type: string;
    target?: unknown;
    currentTarget?: unknown;
    bubbles?: boolean;
    stopPropagation?: () => void;
    preventDefault?: () => void;
  }) {
    ev.target ??= this;
    ev.bubbles ??= true;
    ev.stopPropagation ??= () => {};
    ev.preventDefault ??= () => {};
    let cur: MockNode | null = this;
    while (cur) {
      if (cur instanceof MockElement || cur instanceof MockDocument) {
        ev.currentTarget = cur;
        const list = cur.listeners[ev.type] ?? [];
        for (const fn of list) fn(ev);
      }
      cur = cur.parentNode;
    }
    return true;
  }

  setPointerCapture() {}

  querySelectorAll(predicate: (el: MockElement) => boolean): MockElement[] {
    const out: MockElement[] = [];
    const walk = (node: MockNode) => {
      if (node instanceof MockElement) {
        if (predicate(node)) out.push(node);
      }
      for (const c of node.childNodes) walk(c);
    };
    walk(this);
    return out;
  }
}

class MockDocument extends MockNode {
  body: MockElement;
  activeElement: MockElement | null = null;
  defaultView: unknown = null;
  listeners: Record<string, Listener[]> = {};

  constructor() {
    super(9, null);
    this.ownerDocument = this;
    this.body = new MockElement("body", this);
    this.appendChild(this.body);
  }

  createElement(tag: string): MockElement {
    const el = new MockElement(tag, this);
    if (el.tagName === "SELECT") {
      return new Proxy(el, {
        get(target, prop, receiver) {
          if (typeof prop === "string" && /^\d+$/.test(prop)) {
            return target.childNodes[Number(prop)];
          }
          return Reflect.get(target, prop, receiver);
        },
      });
    }
    return el;
  }
  createElementNS(_ns: string, tag: string): MockElement {
    return new MockElement(tag, this);
  }
  createTextNode(text: string): MockText {
    return new MockText(text, this);
  }
  addEventListener(type: string, fn: Listener) {
    (this.listeners[type] ??= []).push(fn);
  }
  removeEventListener(type: string, fn: Listener) {
    const list = this.listeners[type];
    if (list) this.listeners[type] = list.filter((f) => f !== fn);
  }
}

function installDom() {
  const doc = new MockDocument();
  const winListeners: Record<string, Listener[]> = {};
  class MockHTMLIFrameElement extends MockElement {}
  const storage = new Map<string, string>();
  const mockLocalStorage = {
    getItem(k: string) {
      return storage.has(k) ? storage.get(k)! : null;
    },
    setItem(k: string, v: string) {
      storage.set(k, String(v));
    },
    removeItem(k: string) {
      storage.delete(k);
    },
    clear() {
      storage.clear();
    },
  };
  const win = {
    document: doc,
    HTMLIFrameElement: MockHTMLIFrameElement,
    localStorage: mockLocalStorage,
    addEventListener(type: string, fn: Listener) {
      (winListeners[type] ??= []).push(fn);
    },
    removeEventListener(type: string, fn: Listener) {
      const list = winListeners[type];
      if (list) winListeners[type] = list.filter((f) => f !== fn);
    },
    setTimeout: globalThis.setTimeout.bind(globalThis),
    clearTimeout: globalThis.clearTimeout.bind(globalThis),
  };
  doc.defaultView = win;
  const g = globalThis as Record<string, unknown>;
  g.IS_REACT_ACT_ENVIRONMENT = true;
  g.document = doc;
  g.Element = MockElement;
  g.HTMLElement = MockElement;
  g.HTMLIFrameElement = MockHTMLIFrameElement;
  g.Node = MockNode;
  g.Text = MockText;
  g.window = win;
  g.localStorage = mockLocalStorage;
  return doc;
}

// Event bus and invoke mocks for Tauri frontend APIs
type EventHandler<T = unknown> = (event: { payload: T }) => void;
const eventHandlers = new Map<string, EventHandler[]>();
const invokeCalls: Array<{ cmd: string; args?: Record<string, unknown> }> = [];
let mockLiveStartInfo = {
  device: "Test Mic",
  input_rate: 48000,
  channels: 1,
  sample_format: "F32",
  sample_rate: 16000,
  buffer: "fixed 1024 frames",
};

let mockDebugFiles: Array<{ name: string; path: string; seconds: number }> = [];
let transcribeFileHandler: ((path: string) => Promise<Record<string, unknown>>) | null = null;

mock.module("@tauri-apps/api/core", () => ({
  // The Debug audio tab builds a webview URL for playback.
  convertFileSrc: (path: string) => `asset://localhost/${encodeURIComponent(path)}`,
  invoke: async (cmd: string, args?: Record<string, unknown>) => {
    invokeCalls.push({ cmd, args });
    switch (cmd) {
      case "live_debug_config":
        return { enabled: false, dir: "C:\\temp\\debug" };
      case "live_inject_config":
        return true;
      case "hotkey_error":
        return null;
      case "live_commas_config":
        return false;
      case "live_status":
        return { running: false, capturing: false, transcribing: false, pending_jobs: 0 };
      case "live_start":
        return mockLiveStartInfo;
      case "live_stop":
        return null;
      case "live_debug_files":
        return mockDebugFiles;
      case "transcribe_audio_file":
        if (transcribeFileHandler) {
          return transcribeFileHandler(String(args?.path ?? ""));
        }
        return {
          text: "file result",
          runner_text: "file result",
          language: "en",
          ttft_ms: 20,
          decode_tps: 100,
          raw: '{"text":"file result"}',
          stderr: "",
        };
      case "transcribe_fixture":
        return {
          text: "fixture clean",
          runner_text: 'Fixture, "clean"!',
          language: "en",
          ttft_ms: 42,
          decode_tps: 120,
          raw: '{"text":"Fixture, \\"clean\\"!"}',
          stderr: "",
        };
      default:
        return null;
    }
  },
}));

mock.module("@tauri-apps/api/event", () => ({
  listen: async (name: string, handler: EventHandler) => {
    const list = eventHandlers.get(name) ?? [];
    list.push(handler);
    eventHandlers.set(name, list);
    return () => {
      const cur = eventHandlers.get(name) ?? [];
      eventHandlers.set(
        name,
        cur.filter((h) => h !== handler),
      );
    };
  },
}));

mock.module("@tauri-apps/plugin-dialog", () => ({
  open: async () => null,
}));

async function emitTauri<T>(name: string, payload: T) {
  await act(async () => {
    for (const h of eventHandlers.get(name) ?? []) {
      h({ payload });
    }
  });
}

function makeTick(overrides: Partial<Record<string, unknown>> = {}) {
  return {
    tick: 1,
    utterance: 1000,
    sample_rate: 16000,
    rms_level: 0.12,
    vad_state: "speaking",
    window_sec: 2.0,
    xruns: 0,
    speech_end_ms: 1500,
    process_ms: 120,
    debug_wav: "",
    queued_ticks: 0,
    ttft_ms: 40,
    decode_tps: 50,
    raw_text: "hello",
    lcp_len: 1,
    anchor_offset: 0,
    anchor_method: "exact",
    committed_count: 1,
    committed_new: 1,
    tentative_count: 0,
    final_flush: true,
    confirmed_text: "hello",
    tentative_text: "",
    ...overrides,
  };
}

describe("TDD validation of Bugs 1.1, 1.2, and 1.3", () => {
  let doc: MockDocument;
  let container: MockElement;
  let root: Root;

  beforeEach(async () => {
    eventHandlers.clear();
    invokeCalls.length = 0;
    doc = installDom();
    container = doc.createElement("div");
    doc.body.appendChild(container);
    const { default: App } = await import("../src/App.tsx");
    await act(async () => {
      root = createRoot(container as unknown as HTMLElement);
      root.render(React.createElement(App));
    });
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
  });

  test("Bug 1.1: App.css must style the live speaking data-state ('speaking') emitted by App.tsx/VadState", async () => {
    await emitTauri("live-state", {
      running: true,
      capturing: true,
      transcribing: true,
      pending_jobs: 0,
    });
    await emitTauri("live-level", {
      rms_level: 0.25,
      vad_state: "speaking",
    });

    const vadBadges = container.querySelectorAll((el) =>
      (el.attributes.class ?? "").split(" ").includes("vad"),
    );
    expect(vadBadges.length).toBeGreaterThan(0);
    const emittedState = vadBadges[0].getAttribute("data-state");
    expect(emittedState).toBe("speaking");

    // Parse src/App.css with lightningcss and verify `.vad[data-state="speaking"]` exists.
    const cssPath = path.resolve(import.meta.dir, "../src/App.css");
    const css = fs.readFileSync(cssPath);
    const matchedVadStates: string[] = [];
    transform({
      filename: "App.css",
      code: css,
      visitor: {
        Rule: {
          style(rule) {
            for (const sel of rule.value.selectors) {
              const hasVadClass = sel.some((c) => c.type === "class" && c.name === "vad");
              if (!hasVadClass) continue;
              for (const c of sel) {
                if (
                  c.type === "attribute" &&
                  c.name === "data-state" &&
                  c.operation?.operator === "equal"
                ) {
                  matchedVadStates.push(c.operation.value);
                }
              }
            }
          },
        },
      },
    });

    expect(matchedVadStates).toContain(emittedState!);
  });

  test("Bug 1.2a (frontend): Hotkey-started session clears previous xruns", async () => {
    // Session 1: started via UI button click
    const startBtn = container.querySelectorAll(
      (el) => el.tagName === "BUTTON" && el.textContent.includes("Start live dictation"),
    )[0];
    expect(startBtn).toBeDefined();

    await act(async () => {
      startBtn.dispatchEvent({ type: "click", target: startBtn });
    });
    await emitTauri("live-state", {
      running: true,
      capturing: true,
      transcribing: true,
      pending_jobs: 0,
    });
    await emitTauri("live-xrun", { total: 3 });
    await emitTauri("live-state", {
      running: false,
      capturing: false,
      transcribing: false,
      pending_jobs: 0,
    });

    // Session 2: started via global hotkey (Alt+Space) — NO button click, only backend events!
    await emitTauri("live-state", {
      running: true,
      capturing: true,
      transcribing: true,
      pending_jobs: 0,
    });

    // Xrun notice from Session 1 should have been reset for the new hotkey session
    const xrunNotice = container.querySelectorAll(
      (el) => (el.attributes.class ?? "").includes("notice") && el.textContent.includes("Audio buffer glitches"),
    );
    expect(xrunNotice.length).toBe(0);
  });

  test("Bug 1.2b (frontend): Hotkey-started session begins a new paragraph even within 3 s", async () => {
    // Session 1
    await emitTauri("live-state", {
      running: true,
      capturing: true,
      transcribing: true,
      pending_jobs: 0,
    });
    await emitTauri(
      "live-tick",
      makeTick({
        tick: 1,
        utterance: 1000,
        speech_end_ms: 1500,
        confirmed_text: "first session",
      }),
    );
    await emitTauri("live-state", {
      running: false,
      capturing: false,
      transcribing: false,
      pending_jobs: 0,
    });

    // Session 2 via hotkey (no button click)
    await emitTauri("live-state", {
      running: true,
      capturing: true,
      transcribing: true,
      pending_jobs: 0,
    });

    // Utterance 2000 starts only 500 ms after utterance 1000 ended (< PARAGRAPH_GAP_MS = 3000 ms),
    // yet must begin a new paragraph (`<br><br>`) because it belongs to a new session.
    await emitTauri(
      "live-tick",
      makeTick({
        tick: 1,
        utterance: 2000,
        speech_end_ms: 2500,
        confirmed_text: "second session",
      }),
    );

    const transcriptP = container.querySelectorAll((el) =>
      (el.attributes.class ?? "").split(" ").includes("transcript"),
    )[0];
    expect(transcriptP).toBeDefined();
    const brCount = transcriptP.querySelectorAll((el) => el.tagName === "BR").length;
    expect(brCount).toBe(2);
  });

  test("Bug 1.2c (language sync): Changing Language in Settings syncs to backend so Alt+Space hotkey can use it", async () => {
    const langSelect = container.querySelectorAll(
      (el) => el.tagName === "SELECT" && el.getAttribute("id") === "lang",
    )[0];
    expect(langSelect).toBeDefined();

    invokeCalls.length = 0;
    await act(async () => {
      langSelect.value = "de";
      langSelect.dispatchEvent({ type: "change", target: langSelect });
    });

    const syncedToBackend = invokeCalls.some(
      (c) => c.cmd.includes("language") && c.args && Object.values(c.args).includes("de"),
    );
    expect(syncedToBackend).toBe(true);
  });

  test("Bug 1.3: Stage inspector tick rows across two sessions must not emit duplicate React key warnings", async () => {
    const errors: string[] = [];
    const origError = console.error;
    console.error = (...args: unknown[]) => {
      errors.push(args.map((a) => String(a)).join(" "));
    };

    try {
      // Session 1 emits tick: 1
      await emitTauri(
        "live-tick",
        makeTick({ tick: 1, utterance: 1000, confirmed_text: "session one" }),
      );
      // Session 2 resets Pipeline.tick and also emits tick: 1
      await emitTauri(
        "live-tick",
        makeTick({ tick: 1, utterance: 2000, confirmed_text: "session two" }),
      );

      const dupKeyErrors = errors.filter((msg) => msg.includes("same key"));
      expect(dupKeyErrors).toEqual([]);
    } finally {
      console.error = origError;
    }
  });
});

describe("TDD validation of next 3 bugs (1.4 and 1.6)", () => {
  let doc: MockDocument;
  let container: MockElement;
  let root: Root;

  beforeEach(async () => {
    eventHandlers.clear();
    invokeCalls.length = 0;
    doc = installDom();
    container = doc.createElement("div");
    doc.body.appendChild(container);
    const { default: App } = await import("../src/App.tsx");
    await act(async () => {
      root = createRoot(container as unknown as HTMLElement);
      root.render(React.createElement(App));
    });
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
  });

  test("Bug 1.4a: Running Test Whistle Fixture must preserve existing live transcript segments", async () => {
    await emitTauri(
      "live-tick",
      makeTick({
        tick: 1,
        utterance: 1000,
        speech_end_ms: 1500,
        confirmed_text: "dictated live",
      }),
    );

    const fixtureBtn = container.querySelectorAll(
      (el) => el.tagName === "BUTTON" && el.textContent.includes("Test Whistle Fixture"),
    )[0];
    expect(fixtureBtn).toBeDefined();

    await act(async () => {
      fixtureBtn.dispatchEvent({ type: "click", target: fixtureBtn });
    });

    const transcriptP = container.querySelectorAll((el) =>
      (el.attributes.class ?? "").split(" ").includes("transcript"),
    )[0];
    expect(transcriptP).toBeDefined();
    expect(transcriptP.textContent).toContain("dictated live");
    expect(transcriptP.textContent).toContain("fixture clean");
  });

  test("Bug 1.4b: Raw runner output view after fixture/file run must show runner_text instead of sanitized text", async () => {
    const fixtureBtn = container.querySelectorAll(
      (el) => el.tagName === "BUTTON" && el.textContent.includes("Test Whistle Fixture"),
    )[0];
    expect(fixtureBtn).toBeDefined();

    await act(async () => {
      fixtureBtn.dispatchEvent({ type: "click", target: fixtureBtn });
    });

    const rawBtn = container.querySelectorAll(
      (el) => el.tagName === "BUTTON" && el.textContent === "Raw runner output",
    )[0];
    expect(rawBtn).toBeDefined();

    await act(async () => {
      rawBtn.dispatchEvent({ type: "click", target: rawBtn });
    });

    const transcriptP = container.querySelectorAll((el) =>
      (el.attributes.class ?? "").split(" ").includes("transcript"),
    )[0];
    expect(transcriptP).toBeDefined();
    expect(transcriptP.textContent).toContain('Fixture, "clean"!');
  });

  test("Bug 1.6: live_debug_files Tauri command must be async with spawn_blocking so ffprobe does not freeze IPC", () => {
    const liveRsPath = path.resolve(import.meta.dir, "../src-tauri/src/live.rs");
    const liveRs = fs.readFileSync(liveRsPath, "utf8");
    const match = liveRs.match(/#\[tauri::command\]\s+pub\s+(?:async\s+)?fn\s+live_debug_files[\s\S]{0,400}/);
    expect(match).not.toBeNull();
    expect(match![0]).toMatch(/pub\s+async\s+fn\s+live_debug_files/);
    expect(match![0]).toContain("spawn_blocking");
  });
});

describe("TDD validation of next 3 bugs (1.7, 2.1, and 2.2)", () => {
  test("Bug 1.7: tauri.conf.json must bundle vendor/cactus and fixture resources, and lib.rs must resolve via resource_dir()", () => {
    const confPath = path.resolve(import.meta.dir, "../src-tauri/tauri.conf.json");
    const conf = JSON.parse(fs.readFileSync(confPath, "utf8")) as {
      bundle?: { resources?: unknown };
    };
    const resources = conf.bundle?.resources;
    expect(resources).toBeDefined();
    const serialized = JSON.stringify(resources);
    expect(serialized).toContain("vendor/cactus");
    expect(serialized).toContain("fixtures/test_16k_mono.wav");

    const libRsPath = path.resolve(import.meta.dir, "../src-tauri/src/lib.rs");
    const libRs = fs.readFileSync(libRsPath, "utf8");
    expect(libRs).toContain("resource_dir()");
  });

  test("Bug 2.1: stop_on_input must guard startup grace, ignore own-window clicks, and filter non-typing keys", () => {
    const liveRsPath = path.resolve(import.meta.dir, "../src-tauri/src/live.rs");
    const liveRs = fs.readFileSync(liveRsPath, "utf8");
    const fnStart = liveRs.indexOf("fn stop_on_input(");
    const fnEnd = liveRs.indexOf("pub fn toggle_from_hotkey(");
    expect(fnStart).toBeGreaterThan(-1);
    expect(fnEnd).toBeGreaterThan(fnStart);

    const stopSection = liveRs.slice(fnStart, fnEnd);
    // Must allow a startup grace window before reacting to Alt+Space release skew
    expect(stopSection).toMatch(/Instant::now|GRACE|grace/);
    // Must ignore clicks/keys while Whistle's own window has focus
    expect(stopSection).toContain("own_window_focused");
    // Must not blindly sweep every VK 1..=0xFE without filtering media/lock keys
    expect(stopSection).toMatch(/should_count_vk|is_ignored_vk|VK_CAPITAL/);
  });

  test("Bug 2.2: VAD must require multi-frame onset hold and adapt noise floor beyond VadState::Silence", () => {
    const liveRsPath = path.resolve(import.meta.dir, "../src-tauri/src/live.rs");
    const liveRs = fs.readFileSync(liveRsPath, "utf8");
    const vadStart = liveRs.indexOf("struct VadTracker {");
    const fnEnd = liveRs.indexOf("fn start_utterance(");
    expect(vadStart).toBeGreaterThan(-1);
    expect(fnEnd).toBeGreaterThan(vadStart);

    const vadSection = liveRs.slice(vadStart, fnEnd);
    // Must require consecutive speech frames (onset hold / Pending) instead of opening on 1 frame
    expect(vadSection).toMatch(/onset|Pending|speech_run|consecutive/);
    // Noise floor must adapt outside Silence (e.g. min-tracker / continuous floor helper), not only in Silence branch
    expect(vadSection).toContain("update_floor");
    const stepIdx = vadSection.indexOf("fn step(");
    const fnSection = vadSection.slice(stepIdx);
    expect(fnSection).toContain("self.update_floor(rms)");
  });
});

describe("TDD validation of next 3 bugs (2.3, 2.5, and 3.1)", () => {
  test("Bug 2.3: cut_window() must preserve overlap/energy-aware split and must not leave Hangover emitting silence-only utterances", () => {
    const liveRsPath = path.resolve(import.meta.dir, "../src-tauri/src/live.rs");
    const liveRs = fs.readFileSync(liveRsPath, "utf8");
    const fnStart = liveRs.indexOf("fn cut_window(");
    const fnEnd = liveRs.indexOf("fn maybe_tick(");
    expect(fnStart).toBeGreaterThan(-1);
    expect(fnEnd).toBeGreaterThan(fnStart);

    const cutSection = liveRs.slice(fnStart, fnEnd);
    // Must carry overlap/tail or split at low-energy point instead of clearing everything
    expect(cutSection).toMatch(/overlap|cut_idx|split|drain|PREROLL/i);
    // On Hangover at MAX_WINDOW, must transition cleanly to Silence rather than starting a silence-only utterance
    const onFrameIdx = liveRs.indexOf("fn on_frame(");
    const maxWinSection = liveRs.slice(onFrameIdx, liveRs.indexOf("fn start_utterance("));
    expect(maxWinSection + cutSection).toMatch(/VadState::Speaking|end_utterance|self\.vad\.state\s*=\s*VadState::Silence/);
  });

  test("Bug 2.5: lib.rs must stream WAV decoding in chunks and live.rs must use consistent rounded f32-to-i16 conversion", () => {
    const libRsPath = path.resolve(import.meta.dir, "../src-tauri/src/lib.rs");
    const libRs = fs.readFileSync(libRsPath, "utf8");
    const fnStart = libRs.indexOf("fn decode_wav_to_mono_f32(");
    const fnEnd = libRs.indexOf("fn resample_to_16k_i16(");
    expect(fnStart).toBeGreaterThan(-1);
    expect(fnEnd).toBeGreaterThan(fnStart);

    const decodeSection = libRs.slice(fnStart, fnEnd);
    expect(decodeSection).not.toContain("vec![0u8; info.data_size as usize]");

    const liveRsPath = path.resolve(import.meta.dir, "../src-tauri/src/live.rs");
    const liveRs = fs.readFileSync(liveRsPath, "utf8");
    expect(liveRs).toMatch(/f32_to_i16/);
  });

  test("Bug 3.1: typing.rs must only release actually held modifier keys and chunk large SendInput batches", () => {
    const typingRsPath = path.resolve(import.meta.dir, "../src-tauri/src/typing.rs");
    const typingRs = fs.readFileSync(typingRsPath, "utf8");
    expect(typingRs).toContain("GetAsyncKeyState");
    expect(typingRs).toMatch(/chunks|CHUNK|MAX_BATCH|MAX_SEND_INPUT_BATCH/);
  });
});

describe("TDD validation of next 3 bugs (3.2, 3.3, and 4.2)", () => {
  let doc: MockDocument;
  let container: MockElement;
  let root: Root;

  beforeEach(async () => {
    eventHandlers.clear();
    invokeCalls.length = 0;
    mockDebugFiles = [];
    transcribeFileHandler = null;
    doc = installDom();
    container = doc.createElement("div");
    doc.body.appendChild(container);
    const { default: App } = await import("../src/App.tsx");
    await act(async () => {
      root = createRoot(container as unknown as HTMLElement);
      root.render(React.createElement(App));
    });
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
  });

  test("Bug 3.2: Debug audio must enforce retention pruning and expose a clear command", () => {
    const liveRsPath = path.resolve(import.meta.dir, "../src-tauri/src/live.rs");
    const liveRs = fs.readFileSync(liveRsPath, "utf8");
    expect(liveRs).toMatch(/prune_debug_audio|MAX_DEBUG_AUDIO|DEBUG_AUDIO_MAX/);
    expect(liveRs).toContain("live_clear_debug_audio");
  });

  test("Bug 3.3a: Preferences (theme) must persist across app remount via localStorage", async () => {
    const lightBtn = container.querySelectorAll(
      (el) => el.tagName === "BUTTON" && el.textContent === "Light",
    )[0];
    expect(lightBtn).toBeDefined();

    await act(async () => {
      lightBtn.dispatchEvent({ type: "click", target: lightBtn });
    });

    // Unmount and remount App with the same localStorage
    await act(async () => {
      root.unmount();
    });
    const { default: App } = await import("../src/App.tsx");
    await act(async () => {
      root = createRoot(container as unknown as HTMLElement);
      root.render(React.createElement(App));
    });

    const appDiv = container.querySelectorAll((el) =>
      (el.attributes.class ?? "").split(" ").includes("app"),
    )[0];
    expect(appDiv.getAttribute("data-theme")).toBe("light");
  });

  test("Bug 3.3b: Live dictation canvas must provide a Copy button that copies the transcript", async () => {
    const copied: string[] = [];
    (globalThis as Record<string, unknown>).navigator = {
      clipboard: {
        writeText: async (text: string) => {
          copied.push(text);
        },
      },
    };

    await emitTauri(
      "live-tick",
      makeTick({ tick: 1, utterance: 1000, confirmed_text: "hello copy test" }),
    );

    const canvasHead = container.querySelectorAll((el) =>
      (el.attributes.class ?? "").split(" ").includes("canvas-head"),
    )[0];
    expect(canvasHead).toBeDefined();
    const copyBtn = canvasHead.querySelectorAll(
      (el) => el.tagName === "BUTTON" && el.textContent.toLowerCase().includes("copy"),
    )[0];
    expect(copyBtn).toBeDefined();

    await act(async () => {
      copyBtn.dispatchEvent({ type: "click", target: copyBtn });
    });
    expect(copied.some((c) => c.includes("hello copy test"))).toBe(true);
  });

  test("Bug 3.3c: Batch transcription in Debug audio tab must be cancellable mid-run", async () => {
    mockDebugFiles = [
      { name: "a.wav", path: "C:\\temp\\a.wav", seconds: 2.0 },
      { name: "b.wav", path: "C:\\temp\\b.wav", seconds: 2.0 },
    ];
    let resolveFirst!: (v: Record<string, unknown>) => void;
    const transcribedPaths: string[] = [];
    transcribeFileHandler = (p: string) => {
      transcribedPaths.push(p);
      if (p.endsWith("a.wav")) {
        return new Promise((res) => {
          resolveFirst = res;
        });
      }
      return Promise.resolve({
        text: "second",
        runner_text: "second",
        language: "en",
        ttft_ms: 10,
        decode_tps: 100,
        raw: '{"text":"second"}',
        stderr: "",
      });
    };

    // Switch to Debug audio tab
    const debugTabBtn = container.querySelectorAll(
      (el) => el.tagName === "BUTTON" && el.textContent === "Debug audio",
    )[0];
    expect(debugTabBtn).toBeDefined();
    await act(async () => {
      debugTabBtn.dispatchEvent({ type: "click", target: debugTabBtn });
    });

    const transcribeAllBtn = container.querySelectorAll(
      (el) => el.tagName === "BUTTON" && el.textContent.includes("Transcribe all"),
    )[0];
    expect(transcribeAllBtn).toBeDefined();

    // Start batch (a.wav stays pending)
    await act(async () => {
      transcribeAllBtn.dispatchEvent({ type: "click", target: transcribeAllBtn });
    });

    // Must render a Cancel button while batch is running
    const cancelBtn = container.querySelectorAll(
      (el) => el.tagName === "BUTTON" && el.textContent === "Cancel",
    )[0];
    expect(cancelBtn).toBeDefined();

    await act(async () => {
      cancelBtn.dispatchEvent({ type: "click", target: cancelBtn });
    });
    await act(async () => {
      resolveFirst({
        text: "first",
        runner_text: "first",
        language: "en",
        ttft_ms: 10,
        decode_tps: 100,
        raw: '{"text":"first"}',
        stderr: "",
      });
    });

    // After Cancel, backend cancel_file_transcription was called and b.wav was not transcribed
    expect(invokeCalls.some((c) => c.cmd === "cancel_file_transcription")).toBe(true);
    expect(transcribedPaths).toEqual(["C:\\temp\\a.wav"]);
  });

  test("Bug 4.2: App.css must not retain dead mockup selectors and repo must not keep dual JS lockfiles", () => {
    const cssPath = path.resolve(import.meta.dir, "../src/App.css");
    const css = fs.readFileSync(cssPath);
    const deadClasses = new Set(["words", "word", "timeline", "field"]);
    const foundDead: string[] = [];
    transform({
      filename: "App.css",
      code: css,
      visitor: {
        Rule: {
          style(rule) {
            for (const sel of rule.value.selectors) {
              for (const c of sel) {
                if (c.type === "class" && deadClasses.has(c.name)) {
                  foundDead.push(`.${c.name}`);
                }
              }
            }
          },
        },
      },
    });
    expect(foundDead).toEqual([]);

    const repoRoot = path.resolve(import.meta.dir, "..");
    const hasBunLock = fs.existsSync(path.join(repoRoot, "bun.lock"));
    const hasNpmLock = fs.existsSync(path.join(repoRoot, "package-lock.json"));
    expect(hasBunLock && hasNpmLock).toBe(false);
  });
});

describe("TDD validation of next 3 bugs (5.2 and 5.3; 5.1 is in sanitize.rs)", () => {
  let doc: MockDocument;
  let container: MockElement;
  let root: Root;

  beforeEach(async () => {
    eventHandlers.clear();
    invokeCalls.length = 0;
    mockDebugFiles = [];
    transcribeFileHandler = null;
    doc = installDom();
    container = doc.createElement("div");
    doc.body.appendChild(container);
    const { default: App } = await import("../src/App.tsx");
    await act(async () => {
      root = createRoot(container as unknown as HTMLElement);
      root.render(React.createElement(App));
    });
  });

  afterEach(async () => {
    await act(async () => {
      root.unmount();
    });
  });

  test("Bug 5.2a: Floating pill must respect showDrafts = false and hide tentative words", async () => {
    await emitTauri(
      "live-tick",
      makeTick({
        tick: 1,
        utterance: 1000,
        confirmed_text: "confirmed words",
        tentative_text: "secret draft",
      }),
    );

    // Turn off "Show tentative words" switch
    const draftsSwitch = container.querySelectorAll(
      (el) => el.getAttribute("role") === "switch" && el.getAttribute("aria-labelledby") === "drafts-label",
    )[0];
    expect(draftsSwitch).toBeDefined();
    await act(async () => {
      draftsSwitch.dispatchEvent({ type: "click", target: draftsSwitch });
    });

    // Switch to Floating mode
    const floatingBtn = container.querySelectorAll(
      (el) => el.tagName === "BUTTON" && el.textContent === "Floating",
    )[0];
    expect(floatingBtn).toBeDefined();
    await act(async () => {
      floatingBtn.dispatchEvent({ type: "click", target: floatingBtn });
    });

    const pillText = container.querySelectorAll((el) =>
      (el.attributes.class ?? "").split(" ").includes("pill-text"),
    )[0];
    expect(pillText).toBeDefined();
    expect(pillText.textContent).toContain("confirmed words");
    expect(pillText.textContent).not.toContain("secret draft");
  });

  test("Bug 5.2b: Floating pill must display error messages instead of hiding them", async () => {
    const floatingBtn = container.querySelectorAll(
      (el) => el.tagName === "BUTTON" && el.textContent === "Floating",
    )[0];
    expect(floatingBtn).toBeDefined();
    await act(async () => {
      floatingBtn.dispatchEvent({ type: "click", target: floatingBtn });
    });

    await emitTauri("live-error", "No microphone found.");

    const pill = container.querySelectorAll((el) =>
      (el.attributes.class ?? "").split(" ").includes("pill"),
    )[0];
    expect(pill).toBeDefined();
    expect(pill.textContent).toContain("No microphone found.");
  });

  test("Bug 5.3a: Starting a new live session must clear stale typingStatus failure notice", async () => {
    await emitTauri("live-typing", "failed: target app is elevated");

    const beforeNotice = container.querySelectorAll(
      (el) => (el.attributes.class ?? "").includes("notice") && el.textContent.includes("Typing failed"),
    );
    expect(beforeNotice.length).toBe(1);

    // Start a fresh live session
    await emitTauri("live-state", {
      running: true,
      capturing: true,
      transcribing: true,
      pending_jobs: 0,
    });

    const afterNotice = container.querySelectorAll(
      (el) => (el.attributes.class ?? "").includes("notice") && el.textContent.includes("Typing failed"),
    );
    expect(afterNotice.length).toBe(0);
  });

  test("Bug 5.3b: Clicking Clear must clear stale typingStatus and xruns notices", async () => {
    await emitTauri("live-xrun", { total: 4 });
    await emitTauri("live-typing", "failed: target app is elevated");

    const clearBtn = container.querySelectorAll(
      (el) => el.tagName === "BUTTON" && el.textContent === "Clear",
    )[0];
    expect(clearBtn).toBeDefined();
    await act(async () => {
      clearBtn.dispatchEvent({ type: "click", target: clearBtn });
    });

    const notices = container.querySelectorAll(
      (el) =>
        (el.attributes.class ?? "").includes("notice") &&
        (el.textContent.includes("Typing failed") || el.textContent.includes("Audio buffer glitches")),
    );
    expect(notices.length).toBe(0);
  });
});
