import React, { useState, useEffect, useRef, useMemo } from 'react';
import {
  Mic,
  MicOff,
  Play,
  Pause,
  Square,
  Settings,
  ChevronRight,
  ChevronLeft,
  Eye,
  EyeOff,
  Sun,
  Moon,
  Volume2,
  Clipboard,
  AppWindow,
  Monitor,
  Sliders,
  Activity,
  Command,
  GripHorizontal,
  MousePointerClick,
  Check,
  Power,
  Sparkles,
  RotateCcw,
  Layers
} from 'lucide-react';

// Realistic sample scripts for the live dictation simulation
const SAMPLE_SCRIPTS = [
  "Welcome to WhisperFlow, a calm and distraction-free dictation studio designed for effortless thought capture. As you speak, words appear immediately in a soft draft state before locking into crisp, finalized text. Notice how context-aware corrections smoothly refine earlier words without interrupting your natural speaking rhythm. You can switch seamlessly between this full test window, a minimal floating bar at the bottom of your screen, or a completely invisible background mode.",
  "Let's draft a quick update for the product design sync tomorrow morning. We have finalized the typography scale and refined the subtle transition curves across both light and dark themes. The new low-latency acoustic model reduces perceived delay to under one hundred eighty milliseconds while preserving punctuation accuracy. Please review the interactive prototype ahead of our ten o'clock session.",
  "In quiet mode, the interface steps out of the way so you can stay immersed in your writing environment. The floating capsule gently fades during moments of silence and supports click-through interaction when you need to access underlying windows. Global keyboard shortcuts remain active at all times, giving you instant control over recording and window visibility."
];

// Simulated word revisions (when a tentative word upgrades/corrects before confirming)
const WORD_REVISIONS = {
  "WhisperFlow,": "Whisper Flow,",
  "distraction-free": "distraction free",
  "effortless": "effort less",
  "context-aware": "context aware",
  "WhisperFlow": "Whisper Flow",
  "one hundred eighty": "180",
  "ten o'clock": "10:00",
  "click-through": "click through"
};

export default function App() {
  // Theme state ('light' | 'dark')
  const [theme, setTheme] = useState('dark');

  // Interface display mode: 'full' (Test window), 'floating' (Quiet mode bar), 'hidden' (Shortcut only)
  const [interfaceMode, setInterfaceMode] = useState('full');

  // Dictation engine states: 'idle' | 'listening' | 'paused'
  const [dictationState, setDictationState] = useState('listening');

  // Script & live simulated words state
  const [scriptIndex, setScriptIndex] = useState(0);
  const [words, setWords] = useState([]); // Array of { id, text, status: 'draft'|'confirmed', revised: boolean, appearedAt, confirmedAt }
  const wordPointerRef = useRef(0);

  // Settings state
  const [sidebarOpen, setSidebarOpen] = useState(true);
  const [selectedMic, setSelectedMic] = useState('Studio Condenser USB');
  const [modelSize, setModelSize] = useState('base'); // 'tiny' | 'base' | 'large' | 'whistle'
  const [speedAccuracy, setSpeedAccuracy] = useState(65); // 0 (Fastest) to 100 (Most Accurate)
  const [language, setLanguage] = useState('English (US)');
  const [showDraftWords, setShowDraftWords] = useState(true);
  const [outputTarget, setOutputTarget] = useState('window'); // 'window' | 'clipboard' | 'active_app'

  // Floating bar (Quiet Mode) states
  const [barPosition, setBarPosition] = useState({ x: 0, y: 0 }); // offset from default bottom-center
  const [barWidth, setBarWidth] = useState(520);
  const [autoHideSilence, setAutoHideSilence] = useState(true);
  const [clickThrough, setClickThrough] = useState(false);
  const [isSilentFaded, setIsSilentFaded] = useState(false);
  const lastActivityRef = useRef(Date.now());

  // Dragging & Resizing refs for Floating Bar
  const isDraggingRef = useRef(false);
  const isResizingRef = useRef(false);
  const dragStartRef = useRef({ mouseX: 0, mouseY: 0, startX: 0, startY: 0, startW: 520 });

  // Tray menu & Toast notification states
  const [trayOpen, setTrayOpen] = useState(false);
  const [toastMessage, setToastMessage] = useState(null);
  const toastTimeoutRef = useRef(null);

  // Live audio level meter & diagnostics telemetry
  const [audioLevel, setAudioLevel] = useState(0);
  const [vadState, setVadState] = useState('speech'); // 'speech' | 'silence' | 'inactive'
  const vadStateRef = useRef('speech');
  const [telemetry, setTelemetry] = useState({
    delayMs: 164,
    wpm: 142,
    stability: 98.4,
    events: [] // { id, type: 'appear' | 'confirm', time }
  });

  // Helper: Trigger transient toast notification (especially useful in 'hidden' mode)
  const showNotification = (title, subtitle) => {
    if (toastTimeoutRef.current) clearTimeout(toastTimeoutRef.current);
    setToastMessage({ title, subtitle });
    toastTimeoutRef.current = setTimeout(() => {
      setToastMessage(null);
    }, 2600);
  };

  // Helper: Handle model selection with European language constraint for Whistle
  const handleSelectModel = (newModel) => {
    setModelSize(newModel);
    if (newModel === 'whistle' && language === 'Japanese (日本語)') {
      setLanguage('English (US)');
      showNotification(
        'Language Switched to English (US)',
        'Whistle model supports European languages only'
      );
    }
  };

  // Toggle Dictation (Global Shortcut: Option + Space / Alt + Space)
  const toggleDictation = () => {
    setDictationState((prev) => {
      const next = prev === 'listening' ? 'paused' : 'listening';
      lastActivityRef.current = Date.now();
      setIsSilentFaded(false);
      if (interfaceMode === 'hidden' || next === 'listening') {
        showNotification(
          next === 'listening' ? 'Dictation Started' : 'Dictation Paused',
          next === 'listening' ? `Listening via ${selectedMic}` : 'Press ⌥ Space to resume'
        );
      }
      return next;
    });
  };

  // Stop & Reset Dictation
  const stopDictation = () => {
    setDictationState('idle');
    setAudioLevel(0);
    setWords((prev) =>
      prev.map((w) => (w.status === 'draft' ? { ...w, status: 'confirmed', confirmedAt: Date.now() } : w))
    );
    showNotification('Dictation Stopped', 'All draft words finalized');
  };

  // Clear transcript and restart script
  const resetTranscript = () => {
    setWords([]);
    wordPointerRef.current = 0;
    setScriptIndex((prev) => (prev + 1) % SAMPLE_SCRIPTS.length);
    lastActivityRef.current = Date.now();
    setIsSilentFaded(false);
  };

  // Switch interface mode helper
  const changeInterfaceMode = (mode) => {
    setInterfaceMode(mode);
    if (mode === 'hidden') {
      showNotification(
        'Hidden Mode Active',
        'Press ⌥ Space to toggle dictation, or ⌥⇧ D to restore window'
      );
    } else if (mode === 'floating') {
      setIsSilentFaded(false);
      lastActivityRef.current = Date.now();
    }
  };

  // Global keyboard shortcuts listener:
  // Alt/Option + Space -> Toggle Dictation
  // Alt/Option + Shift + D -> Toggle Test Window / Quiet Mode
  useEffect(() => {
    const handleKeyDown = (e) => {
      if (e.altKey && e.code === 'Space') {
        e.preventDefault();
        toggleDictation();
      } else if (e.altKey && e.shiftKey && (e.code === 'KeyD' || e.key.toLowerCase() === 'd')) {
        e.preventDefault();
        setInterfaceMode((prev) => {
          const next = prev === 'full' ? 'floating' : 'full';
          if (next === 'floating') {
            setIsSilentFaded(false);
            lastActivityRef.current = Date.now();
          }
          return next;
        });
      }
    };
    window.addEventListener('keydown', handleKeyDown);
    return () => window.removeEventListener('keydown', handleKeyDown);
  }, [interfaceMode, selectedMic]);

  // Simulated audio meter & silence auto-hide monitor
  useEffect(() => {
    const meterInterval = setInterval(() => {
      if (dictationState === 'listening') {
        // Simulate natural speech cadence with brief VAD silence pauses
        const cycle = Math.sin(Date.now() / 1100);
        const isSpeakingBurst = cycle > -0.25;
        const nextVad = isSpeakingBurst ? 'speech' : 'silence';
        vadStateRef.current = nextVad;
        setVadState(nextVad);

        const targetLevel = isSpeakingBurst
          ? Math.floor(32 + Math.random() * 60)
          : Math.floor(2 + Math.random() * 7);
        setAudioLevel(targetLevel);
      } else {
        vadStateRef.current = 'inactive';
        setVadState('inactive');
        setAudioLevel(0);
      }

      // Auto-hide check for Floating Bar after 4.5 seconds of inactivity/pause
      if (interfaceMode === 'floating' && autoHideSilence) {
        const silentDuration = Date.now() - lastActivityRef.current;
        if (dictationState !== 'listening' && silentDuration > 3500) {
          setIsSilentFaded(true);
        } else if (dictationState === 'listening') {
          setIsSilentFaded(false);
        }
      } else {
        setIsSilentFaded(false);
      }
    }, 120);

    return () => clearInterval(meterInterval);
  }, [dictationState, interfaceMode, autoHideSilence]);

  // Core Live Transcription Simulation Loop
  useEffect(() => {
    if (dictationState !== 'listening') return;

    const scriptTokens = SAMPLE_SCRIPTS[scriptIndex].split(' ');
    // Adjust cadence slightly based on speedAccuracy slider
    const baseInterval = 240 + Math.round((speedAccuracy / 100) * 140);

    const streamInterval = setInterval(() => {
      const now = Date.now();
      const isSilence = vadStateRef.current === 'silence';
      if (!isSilence) {
        lastActivityRef.current = now;
      }

      setWords((prevWords) => {
        let updated = [...prevWords];

        // 1. Confirm older draft words (keep ~2-3 tentative words at the tail)
        const draftIndices = updated
          .map((w, idx) => (w.status === 'draft' ? idx : -1))
          .filter((idx) => idx !== -1);

        if (draftIndices.length > 2) {
          const idxToConfirm = draftIndices[0];
          const wordObj = updated[idxToConfirm];
          // Check if this word undergoes a contextual revision right as it confirms
          const revisedText = WORD_REVISIONS[wordObj.text] || wordObj.text;
          const wasRevised = revisedText !== wordObj.text || Math.random() < 0.14;

          updated[idxToConfirm] = {
            ...wordObj,
            text: revisedText,
            status: 'confirmed',
            revised: wasRevised,
            confirmedAt: now
          };

          // Clear the brief highlight flag after 750ms
          const targetId = wordObj.id;
          setTimeout(() => {
            setWords((curr) =>
              curr.map((item) => (item.id === targetId ? { ...item, revised: false } : item))
            );
          }, 750);

          // Record timeline confirmation event
          setTelemetry((prevTel) => ({
            ...prevTel,
            delayMs: Math.max(
              75,
              Math.round(
                (modelSize === 'tiny'
                  ? 95
                  : modelSize === 'whistle'
                  ? 125
                  : modelSize === 'base'
                  ? 155
                  : 220) +
                  (speedAccuracy - 50) * 0.8 +
                  (Math.random() * 18 - 9)
              )
            ),
            wpm: Math.round(132 + Math.random() * 24),
            stability: Number(
              Math.min(99.9, 95.5 + (speedAccuracy / 100) * 4.2 + (Math.random() * 0.4 - 0.2)).toFixed(1)
            ),
            events: [...prevTel.events.slice(-28), { id: `${now}-c`, type: 'confirm', time: now }]
          }));
        }

        // 2. Append next word from script as a tentative draft word (only when VAD detects speech)
        if (!isSilence && wordPointerRef.current < scriptTokens.length) {
          const nextToken = scriptTokens[wordPointerRef.current];
          wordPointerRef.current += 1;

          updated.push({
            id: `${scriptIndex}-${wordPointerRef.current}-${now}`,
            text: nextToken,
            status: 'draft',
            revised: false,
            appearedAt: now,
            confirmedAt: null
          });

          setTelemetry((prevTel) => ({
            ...prevTel,
            events: [...prevTel.events.slice(-28), { id: `${now}-a`, type: 'appear', time: now }]
          }));
        } else if (!isSilence) {
          // Loop seamlessly to next sample paragraph after a brief pause
          if (draftIndices.length === 0) {
            wordPointerRef.current = 0;
            setScriptIndex((prev) => (prev + 1) % SAMPLE_SCRIPTS.length);
            return [];
          }
        }

        return updated;
      });
    }, baseInterval);

    return () => clearInterval(streamInterval);
  }, [dictationState, scriptIndex, speedAccuracy, modelSize]);

  // Mouse handlers for dragging & resizing the Floating Bar
  useEffect(() => {
    const handleMouseMove = (e) => {
      if (isDraggingRef.current) {
        const dx = e.clientX - dragStartRef.current.mouseX;
        const dy = e.clientY - dragStartRef.current.mouseY;
        setBarPosition({
          x: dragStartRef.current.startX + dx,
          y: dragStartRef.current.startY + dy
        });
      } else if (isResizingRef.current) {
        const dx = e.clientX - dragStartRef.current.mouseX;
        const nextWidth = Math.min(820, Math.max(320, dragStartRef.current.startW + dx * 2));
        setBarWidth(nextWidth);
      }
    };

    const handleMouseUp = () => {
      isDraggingRef.current = false;
      isResizingRef.current = false;
    };

    window.addEventListener('mousemove', handleMouseMove);
    window.addEventListener('mouseup', handleMouseUp);
    return () => {
      window.removeEventListener('mousemove', handleMouseMove);
      window.removeEventListener('mouseup', handleMouseUp);
    };
  }, []);

  const startBarDrag = (e) => {
    if (clickThrough) return;
    isDraggingRef.current = true;
    dragStartRef.current = {
      mouseX: e.clientX,
      mouseY: e.clientY,
      startX: barPosition.x,
      startY: barPosition.y,
      startW: barWidth
    };
  };

  const startBarResize = (e) => {
    if (clickThrough) return;
    e.stopPropagation();
    isResizingRef.current = true;
    dragStartRef.current = {
      mouseX: e.clientX,
      mouseY: e.clientY,
      startX: barPosition.x,
      startY: barPosition.y,
      startW: barWidth
    };
  };

  // Compute visible words respecting "Show grey draft words" toggle
  const visibleWords = useMemo(() => {
    if (showDraftWords) return words;
    return words.filter((w) => w.status === 'confirmed');
  }, [words, showDraftWords]);

  // Compute the latest line & draft tail for Quiet Mode Floating Bar
  const floatingLineData = useMemo(() => {
    const confirmed = words.filter((w) => w.status === 'confirmed');
    const drafts = showDraftWords ? words.filter((w) => w.status === 'draft') : [];
    const recentConfirmed = confirmed.slice(-9).map((w) => w.text).join(' ');
    const draftTail = drafts.map((w) => w.text).join(' ');
    return { recentConfirmed, draftTail };
  }, [words, showDraftWords]);

  const isDark = theme === 'dark';

  // Status badge styling helper
  const statusConfig = {
    listening: {
      label: 'Listening',
      dot: 'bg-emerald-500 animate-pulse',
      pill: isDark
        ? 'bg-emerald-500/10 text-emerald-300 border-emerald-500/25'
        : 'bg-emerald-50 text-emerald-700 border-emerald-200'
    },
    paused: {
      label: 'Paused',
      dot: 'bg-amber-400',
      pill: isDark
        ? 'bg-amber-500/10 text-amber-300 border-amber-500/25'
        : 'bg-amber-50 text-amber-700 border-amber-200'
    },
    idle: {
      label: 'Idle',
      dot: isDark ? 'bg-zinc-500' : 'bg-stone-400',
      pill: isDark
        ? 'bg-zinc-800/80 text-zinc-400 border-zinc-700/70'
        : 'bg-stone-100 text-stone-600 border-stone-200'
    }
  }[dictationState];

  return (
    <div
      className={`min-h-screen w-full transition-colors duration-300 select-none flex flex-col justify-between relative overflow-hidden font-sans ${
        isDark
          ? 'bg-[#0c0d10] text-zinc-100'
          : 'bg-[#f6f5f2] text-stone-800'
      }`}
    >
      {/* Subtle Ambient Background Texture / Simulated Desktop Wallpaper */}
      <div
        className="pointer-events-none absolute inset-0 opacity-40 transition-opacity duration-500"
        style={{
          backgroundImage: isDark
            ? 'radial-gradient(circle at 50% 0%, rgba(99, 102, 241, 0.08), transparent 60%)'
            : 'radial-gradient(circle at 50% 0%, rgba(120, 113, 108, 0.08), transparent 60%)'
        }}
      />

      {/* TOP SYSTEM MENU BAR (Always accessible for Tray Mockup, Mode Switcher, and Theme Toggle) */}
      <header
        className={`relative z-40 h-11 px-4 sm:px-6 flex items-center justify-between border-b backdrop-blur-md transition-colors ${
          isDark
            ? 'bg-zinc-950/75 border-zinc-800/80 text-zinc-300'
            : 'bg-white/75 border-stone-200/80 text-stone-600'
        }`}
      >
        {/* Left: App Brand & Active Mode Indicator */}
        <div className="flex items-center gap-3">
          <div className="flex items-center gap-2">
            <span
              className={`w-2.5 h-2.5 rounded-full transition-colors ${
                dictationState === 'listening'
                  ? 'bg-emerald-500 shadow-[0_0_10px_rgba(16,185,129,0.65)]'
                  : dictationState === 'paused'
                  ? 'bg-amber-400'
                  : isDark
                  ? 'bg-zinc-600'
                  : 'bg-stone-400'
              }`}
            />
            <span className={`text-xs font-semibold tracking-tight ${isDark ? 'text-zinc-100' : 'text-stone-900'}`}>
              WhisperFlow
            </span>
          </div>

          <span className={`hidden sm:inline-block text-xs ${isDark ? 'text-zinc-600' : 'text-stone-300'}`}>|</span>

          {/* Quick Interface Switcher Pills in Top Bar */}
          <div
            className={`hidden md:flex items-center p-0.5 rounded-lg border text-[11px] ${
              isDark ? 'bg-zinc-900/90 border-zinc-800' : 'bg-stone-100/90 border-stone-200/80'
            }`}
          >
            {[
              { id: 'full', label: 'Test Window' },
              { id: 'floating', label: 'Quiet Bar' },
              { id: 'hidden', label: 'Hidden' }
            ].map((item) => (
              <button
                key={item.id}
                onClick={() => changeInterfaceMode(item.id)}
                className={`px-2.5 py-1 rounded-md font-medium transition-all ${
                  interfaceMode === item.id
                    ? isDark
                      ? 'bg-zinc-800 text-zinc-100 shadow-sm'
                      : 'bg-white text-stone-900 shadow-sm'
                    : isDark
                    ? 'text-zinc-400 hover:text-zinc-200'
                    : 'text-stone-500 hover:text-stone-800'
                }`}
              >
                {item.label}
              </button>
            ))}
          </div>
        </div>

        {/* Right: Global Shortcut Hint, Theme Switch, and System Tray Icon */}
        <div className="flex items-center gap-2 sm:gap-3">
          <div
            className={`hidden lg:flex items-center gap-1.5 text-[11px] px-2.5 py-1 rounded-md border ${
              isDark
                ? 'bg-zinc-900/60 border-zinc-800/80 text-zinc-400'
                : 'bg-stone-100/70 border-stone-200/70 text-stone-500'
            }`}
          >
            <span>Toggle:</span>
            <kbd className={`font-mono px-1 rounded ${isDark ? 'bg-zinc-800 text-zinc-200' : 'bg-white text-stone-700 border border-stone-200'}`}>
              ⌥ Space
            </kbd>
            <span className="mx-1 opacity-40">•</span>
            <span>Window:</span>
            <kbd className={`font-mono px-1 rounded ${isDark ? 'bg-zinc-800 text-zinc-200' : 'bg-white text-stone-700 border border-stone-200'}`}>
              ⌥⇧ D
            </kbd>
          </div>

          {/* Theme Toggle */}
          <button
            onClick={() => setTheme(isDark ? 'light' : 'dark')}
            title={`Switch to ${isDark ? 'light' : 'dark'} theme`}
            className={`p-1.5 rounded-lg border transition-colors ${
              isDark
                ? 'bg-zinc-900 border-zinc-800 text-zinc-300 hover:bg-zinc-800'
                : 'bg-white border-stone-200 text-stone-600 hover:bg-stone-100'
            }`}
          >
            {isDark ? <Sun className="w-3.5 h-3.5" /> : <Moon className="w-3.5 h-3.5" />}
          </button>

          {/* System Tray Mockup Trigger */}
          <div className="relative">
            <button
              onClick={() => setTrayOpen((prev) => !prev)}
              className={`flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border text-xs font-medium transition-colors ${
                trayOpen
                  ? isDark
                    ? 'bg-indigo-500/20 border-indigo-500/40 text-indigo-300'
                    : 'bg-indigo-50 border-indigo-200 text-indigo-700'
                  : isDark
                  ? 'bg-zinc-900 border-zinc-800 text-zinc-300 hover:bg-zinc-800'
                  : 'bg-white border-stone-200 text-stone-700 hover:bg-stone-100'
              }`}
            >
              <Mic className="w-3.5 h-3.5" />
              <span className="hidden sm:inline">Tray</span>
            </button>

            {/* Tray Popover Menu */}
            {trayOpen && (
              <>
                <div
                  className="fixed inset-0 z-40"
                  onClick={() => setTrayOpen(false)}
                />
                <div
                  className={`absolute right-0 mt-2 w-60 rounded-xl border shadow-2xl p-1.5 z-50 backdrop-blur-xl transition-all ${
                    isDark
                      ? 'bg-zinc-900/95 border-zinc-800 text-zinc-200'
                      : 'bg-white/95 border-stone-200 text-stone-800'
                  }`}
                >
                  <div className={`px-3 py-2 border-b mb-1 flex items-center justify-between ${isDark ? 'border-zinc-800' : 'border-stone-100'}`}>
                    <div>
                      <p className="text-xs font-semibold">WhisperFlow Tray</p>
                      <p className={`text-[11px] ${isDark ? 'text-zinc-400' : 'text-stone-500'}`}>
                        {statusConfig.label} • {modelSize}
                      </p>
                    </div>
                    <span className={`w-2 h-2 rounded-full ${statusConfig.dot}`} />
                  </div>

                  <button
                    onClick={() => {
                      toggleDictation();
                      setTrayOpen(false);
                    }}
                    className={`w-full flex items-center justify-between px-3 py-2 rounded-lg text-xs transition-colors ${
                      isDark ? 'hover:bg-zinc-800' : 'hover:bg-stone-100'
                    }`}
                  >
                    <span className="flex items-center gap-2 font-medium">
                      {dictationState === 'listening' ? (
                        <>
                          <Pause className="w-3.5 h-3.5 text-amber-400" />
                          Pause Dictation
                        </>
                      ) : (
                        <>
                          <Play className="w-3.5 h-3.5 text-emerald-500" />
                          Start Dictation
                        </>
                      )}
                    </span>
                    <span className={`text-[10px] font-mono ${isDark ? 'text-zinc-500' : 'text-stone-400'}`}>
                      ⌥ Space
                    </span>
                  </button>

                  <button
                    onClick={() => {
                      changeInterfaceMode(interfaceMode === 'full' ? 'floating' : 'full');
                      setTrayOpen(false);
                    }}
                    className={`w-full flex items-center justify-between px-3 py-2 rounded-lg text-xs transition-colors ${
                      isDark ? 'hover:bg-zinc-800' : 'hover:bg-stone-100'
                    }`}
                  >
                    <span className="flex items-center gap-2">
                      {interfaceMode === 'full' ? (
                        <>
                          <EyeOff className="w-3.5 h-3.5 opacity-75" />
                          Hide Test Window
                        </>
                      ) : (
                        <>
                          <Eye className="w-3.5 h-3.5 opacity-75" />
                          Show Test Window
                        </>
                      )}
                    </span>
                    <span className={`text-[10px] font-mono ${isDark ? 'text-zinc-500' : 'text-stone-400'}`}>
                      ⌥⇧ D
                    </span>
                  </button>

                  <button
                    onClick={() => {
                      changeInterfaceMode('full');
                      setSidebarOpen(true);
                      setTrayOpen(false);
                    }}
                    className={`w-full flex items-center gap-2 px-3 py-2 rounded-lg text-xs transition-colors ${
                      isDark ? 'hover:bg-zinc-800' : 'hover:bg-stone-100'
                    }`}
                  >
                    <Settings className="w-3.5 h-3.5 opacity-75" />
                    <span>Settings...</span>
                  </button>

                  <div className={`my-1 border-t ${isDark ? 'border-zinc-800' : 'border-stone-100'}`} />

                  <button
                    onClick={() => {
                      stopDictation();
                      changeInterfaceMode('hidden');
                      setTrayOpen(false);
                      showNotification('WhisperFlow Quit', 'Simulated background process stopped');
                    }}
                    className={`w-full flex items-center gap-2 px-3 py-2 rounded-lg text-xs text-rose-500 transition-colors ${
                      isDark ? 'hover:bg-rose-500/10' : 'hover:bg-rose-50'
                    }`}
                  >
                    <Power className="w-3.5 h-3.5" />
                    <span>Quit WhisperFlow</span>
                  </button>
                </div>
              </>
            )}
          </div>
        </div>
      </header>

      {/* MAIN WORKSPACE CANVAS */}
      <main className="relative z-10 flex-1 flex items-center justify-center p-4 sm:p-6 lg:p-8">
        {/* ===================================================================== */}
        {/* 1. TEST WINDOW (FULL VIEW)                                            */}
        {/* ===================================================================== */}
        {interfaceMode === 'full' && (
          <div
            className={`w-full max-w-5xl rounded-2xl border shadow-2xl overflow-hidden flex flex-col transition-all duration-300 ${
              isDark
                ? 'bg-[#13151a]/95 border-zinc-800/90 shadow-black/50'
                : 'bg-white/95 border-stone-200/90 shadow-stone-300/40'
            }`}
          >
            {/* Window Top Control Bar */}
            <div
              className={`px-5 py-4 border-b flex flex-wrap items-center justify-between gap-4 ${
                isDark ? 'border-zinc-800/80 bg-zinc-900/40' : 'border-stone-200/80 bg-stone-50/70'
              }`}
            >
              {/* Left: Primary Start/Stop Button + Status Chip */}
              <div className="flex items-center gap-3.5">
                <button
                  onClick={toggleDictation}
                  className={`flex items-center gap-2.5 px-4 py-2.5 rounded-xl font-medium text-sm transition-all shadow-sm active:scale-[0.98] ${
                    dictationState === 'listening'
                      ? 'bg-rose-500 hover:bg-rose-600 text-white shadow-rose-500/20'
                      : isDark
                      ? 'bg-indigo-500 hover:bg-indigo-400 text-white shadow-indigo-500/20'
                      : 'bg-stone-900 hover:bg-stone-800 text-white shadow-stone-900/15'
                  }`}
                >
                  {dictationState === 'listening' ? (
                    <>
                      <Square className="w-4 h-4 fill-current" />
                      <span>Pause Dictation</span>
                    </>
                  ) : (
                    <>
                      <Mic className="w-4 h-4" />
                      <span>Start Dictation</span>
                    </>
                  )}
                </button>

                {/* Status Chip */}
                <div
                  className={`inline-flex items-center gap-2 px-3 py-1.5 rounded-full border text-xs font-medium ${statusConfig.pill}`}
                >
                  <span className={`w-2 h-2 rounded-full ${statusConfig.dot}`} />
                  <span>{statusConfig.label}</span>
                </div>

                {/* VAD (Voice Activity Detection) Indicator Pill */}
                <div
                  title="Voice Activity Detection status"
                  className={`hidden sm:inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-full border text-[11px] font-medium transition-colors duration-300 ${
                    dictationState !== 'listening'
                      ? isDark
                        ? 'bg-zinc-900/60 border-zinc-800/70 text-zinc-500'
                        : 'bg-stone-100/70 border-stone-200/70 text-stone-400'
                      : vadState === 'speech'
                      ? isDark
                        ? 'bg-sky-500/10 border-sky-500/25 text-sky-300'
                        : 'bg-sky-50 border-sky-200 text-sky-700'
                      : isDark
                      ? 'bg-zinc-800/80 border-zinc-700/80 text-zinc-400'
                      : 'bg-stone-100 border-stone-200 text-stone-500'
                  }`}
                >
                  <span
                    className={`w-1.5 h-1.5 rounded-full transition-colors ${
                      dictationState !== 'listening'
                        ? isDark
                          ? 'bg-zinc-600'
                          : 'bg-stone-300'
                        : vadState === 'speech'
                        ? 'bg-sky-400 animate-ping'
                        : isDark
                        ? 'bg-zinc-500'
                        : 'bg-stone-400'
                    }`}
                  />
                  <span>
                    VAD:{' '}
                    {dictationState !== 'listening'
                      ? 'Off'
                      : vadState === 'speech'
                      ? 'Speech'
                      : 'Silence'}
                  </span>
                </div>
              </div>

              {/* Center: Microphone Selector + Live Level Meter */}
              <div className="flex items-center gap-3 flex-1 min-w-[220px] max-w-sm">
                <div
                  className={`flex items-center gap-2 px-3 py-1.5 rounded-xl border w-full ${
                    isDark
                      ? 'bg-zinc-900/90 border-zinc-800 text-zinc-300'
                      : 'bg-white border-stone-200 text-stone-700'
                  }`}
                >
                  <Volume2 className="w-4 h-4 opacity-60 shrink-0" />
                  <select
                    value={selectedMic}
                    onChange={(e) => setSelectedMic(e.target.value)}
                    className="bg-transparent text-xs font-medium focus:outline-none w-full truncate cursor-pointer"
                  >
                    <option value="Studio Condenser USB" className={isDark ? 'bg-zinc-900' : 'bg-white'}>
                      Studio Condenser USB
                    </option>
                    <option value="MacBook Pro Microphone" className={isDark ? 'bg-zinc-900' : 'bg-white'}>
                      MacBook Pro Microphone
                    </option>
                    <option value="AirPods Pro (Hands-Free)" className={isDark ? 'bg-zinc-900' : 'bg-white'}>
                      AirPods Pro (Hands-Free)
                    </option>
                  </select>

                  {/* Segmented Mini Level Meter */}
                  <div className="flex items-end gap-0.5 h-3.5 pl-2 border-l border-current/10 shrink-0">
                    {[15, 32, 50, 68, 85].map((threshold, idx) => {
                      const active = audioLevel >= threshold;
                      return (
                        <span
                          key={idx}
                          style={{ height: `${45 + idx * 13}%` }}
                          className={`w-1 rounded-full transition-all duration-100 ${
                            active
                              ? idx >= 4
                                ? 'bg-amber-400'
                                : 'bg-emerald-500'
                              : isDark
                              ? 'bg-zinc-700'
                              : 'bg-stone-200'
                          }`}
                        />
                      );
                    })}
                  </div>
                </div>
              </div>

              {/* Right: Shortcut Hint, Hide Window Button, Sidebar Collapse */}
              <div className="flex items-center gap-2">
                <div
                  className={`hidden xl:flex items-center gap-1.5 text-xs px-2.5 py-1.5 rounded-lg border ${
                    isDark
                      ? 'bg-zinc-900/70 border-zinc-800 text-zinc-400'
                      : 'bg-stone-100 border-stone-200 text-stone-500'
                  }`}
                >
                  <Command className="w-3.5 h-3.5 opacity-70" />
                  <span>⌥ Space</span>
                </div>

                {/* Hide Window Button -> switches to Quiet Mode floating bar */}
                <button
                  onClick={() => changeInterfaceMode('floating')}
                  title="Hide test window into floating bar (⌥⇧ D)"
                  className={`flex items-center gap-1.5 px-3 py-1.5 rounded-xl border text-xs font-medium transition-colors ${
                    isDark
                      ? 'bg-zinc-900 hover:bg-zinc-800 border-zinc-800 text-zinc-300'
                      : 'bg-white hover:bg-stone-100 border-stone-200 text-stone-700'
                  }`}
                >
                  <EyeOff className="w-3.5 h-3.5" />
                  <span>Hide Window</span>
                </button>

                {/* Collapse/Expand Settings Panel */}
                <button
                  onClick={() => setSidebarOpen((prev) => !prev)}
                  title={sidebarOpen ? 'Collapse settings' : 'Expand settings'}
                  className={`p-2 rounded-xl border transition-colors ${
                    isDark
                      ? 'bg-zinc-900 hover:bg-zinc-800 border-zinc-800 text-zinc-300'
                      : 'bg-white hover:bg-stone-100 border-stone-200 text-stone-700'
                  }`}
                >
                  {sidebarOpen ? (
                    <ChevronRight className="w-4 h-4" />
                  ) : (
                    <Sliders className="w-4 h-4" />
                  )}
                </button>
              </div>
            </div>

            {/* Body: Main Live Text Area + Collapsible Settings Panel */}
            <div className="flex flex-col lg:flex-row min-h-[420px]">
              {/* Left/Center: Live Dictation Text Canvas */}
              <div className="flex-1 flex flex-col justify-between p-6 sm:p-8 lg:p-10">
                <div className="flex items-center justify-between mb-4">
                  <div className="flex items-center gap-2 text-xs font-medium opacity-60">
                    <span>LIVE TRANSCRIPT</span>
                    <span>•</span>
                    <span>{language}</span>
                  </div>

                  <div className="flex items-center gap-2">
                    <button
                      onClick={resetTranscript}
                      className={`inline-flex items-center gap-1.5 px-2.5 py-1 rounded-lg text-xs transition-colors ${
                        isDark
                          ? 'text-zinc-400 hover:text-zinc-200 hover:bg-zinc-800/70'
                          : 'text-stone-500 hover:text-stone-800 hover:bg-stone-100'
                      }`}
                    >
                      <RotateCcw className="w-3 h-3" />
                      <span>New Sample</span>
                    </button>
                  </div>
                </div>

                {/* Live Words Stream */}
                <div className="flex-1 overflow-y-auto pr-2 leading-relaxed text-xl sm:text-2xl font-normal tracking-tight select-text">
                  {visibleWords.length === 0 ? (
                    <p className={`italic text-lg ${isDark ? 'text-zinc-600' : 'text-stone-400'}`}>
                      {dictationState === 'listening'
                        ? 'Listening for speech...'
                        : 'Press Start Dictation or ⌥ Space to begin speaking...'}
                    </p>
                  ) : (
                    <div className="flex flex-wrap gap-x-1.5 gap-y-2 items-baseline">
                      {visibleWords.map((word) => {
                        const isDraft = word.status === 'draft';
                        return (
                          <span
                            key={word.id}
                            className={`px-1 rounded-md transition-all duration-300 ${
                              isDraft
                                ? isDark
                                  ? 'text-zinc-500'
                                  : 'text-stone-400'
                                : word.revised
                                ? isDark
                                  ? 'bg-indigo-500/25 text-indigo-200 shadow-[0_0_12px_rgba(99,102,241,0.2)]'
                                  : 'bg-amber-200/70 text-stone-900'
                                : isDark
                                ? 'text-zinc-100'
                                : 'text-stone-900'
                            }`}
                          >
                            {word.text}
                          </span>
                        );
                      })}
                      {dictationState === 'listening' && (
                        <span
                          className={`inline-block w-0.5 h-6 ml-0.5 align-middle animate-pulse ${
                            isDark ? 'bg-indigo-400' : 'bg-stone-800'
                          }`}
                        />
                      )}
                    </div>
                  )}
                </div>

                {/* Legend & Output Destination Indicator */}
                <div
                  className={`mt-8 pt-4 border-t flex flex-wrap items-center justify-between gap-3 text-xs ${
                    isDark ? 'border-zinc-800/80 text-zinc-400' : 'border-stone-200/80 text-stone-500'
                  }`}
                >
                  <div className="flex items-center gap-4">
                    <span className="flex items-center gap-1.5">
                      <span className={`w-2 h-2 rounded-full ${isDark ? 'bg-zinc-200' : 'bg-stone-800'}`} />
                      Confirmed
                    </span>
                    <span className="flex items-center gap-1.5">
                      <span className={`w-2 h-2 rounded-full ${isDark ? 'bg-zinc-600' : 'bg-stone-300'}`} />
                      Tentative draft
                    </span>
                    <span className="flex items-center gap-1.5">
                      <span
                        className={`w-2 h-2 rounded-full ${
                          isDark ? 'bg-indigo-400' : 'bg-amber-400'
                        }`}
                      />
                      Auto-refined
                    </span>
                  </div>

                  <div className="flex items-center gap-1.5">
                    <span>Routing to:</span>
                    <span className={`font-medium ${isDark ? 'text-zinc-200' : 'text-stone-800'}`}>
                      {outputTarget === 'window'
                        ? 'This Window'
                        : outputTarget === 'clipboard'
                        ? 'System Clipboard'
                        : 'Active Application'}
                    </span>
                  </div>
                </div>
              </div>

              {/* Right: Collapsible Settings Panel */}
              {sidebarOpen && (
                <aside
                  className={`w-full lg:w-80 border-t lg:border-t-0 lg:border-l p-5 sm:p-6 flex flex-col gap-5 transition-all ${
                    isDark
                      ? 'border-zinc-800/80 bg-zinc-900/30'
                      : 'border-stone-200/80 bg-stone-50/60'
                  }`}
                >
                  <div className="flex items-center justify-between">
                    <h2 className="text-xs font-semibold uppercase tracking-wider opacity-70">
                      Preferences
                    </h2>
                    <Sliders className="w-3.5 h-3.5 opacity-50" />
                  </div>

                  {/* Setting 1: Show Interface Switch (3 states) */}
                  <div className="space-y-2">
                    <label className="text-xs font-medium flex items-center justify-between">
                      <span>Show interface</span>
                      <span className={`text-[11px] ${isDark ? 'text-zinc-500' : 'text-stone-400'}`}>
                        Display mode
                      </span>
                    </label>
                    <div
                      className={`grid grid-cols-3 p-1 rounded-xl border text-[11px] font-medium ${
                        isDark
                          ? 'bg-zinc-950/80 border-zinc-800'
                          : 'bg-stone-200/60 border-stone-200'
                      }`}
                    >
                      {[
                        { id: 'full', label: 'Full Window' },
                        { id: 'floating', label: 'Floating Bar' },
                        { id: 'hidden', label: 'Hidden' }
                      ].map((mode) => (
                        <button
                          key={mode.id}
                          onClick={() => changeInterfaceMode(mode.id)}
                          className={`py-1.5 px-1 rounded-lg transition-all text-center ${
                            interfaceMode === mode.id
                              ? isDark
                                ? 'bg-zinc-800 text-white shadow-sm'
                                : 'bg-white text-stone-900 shadow-sm'
                              : isDark
                              ? 'text-zinc-400 hover:text-zinc-200'
                              : 'text-stone-600 hover:text-stone-900'
                          }`}
                        >
                          {mode.label}
                        </button>
                      ))}
                    </div>
                  </div>

                  {/* Setting 2: Model Size */}
                  <div className="space-y-2">
                    <div className="flex items-center justify-between">
                      <label className="text-xs font-medium block">Model size</label>
                      {modelSize === 'whistle' && (
                        <span className={`text-[10px] ${isDark ? 'text-indigo-400' : 'text-indigo-600'}`}>
                          EU languages only
                        </span>
                      )}
                    </div>
                    <div className="grid grid-cols-2 gap-1.5">
                      {[
                        { id: 'tiny', label: 'Tiny', desc: '39 MB' },
                        { id: 'base', label: 'Base', desc: '142 MB' },
                        { id: 'large', label: 'Large', desc: '1.5 GB' },
                        { id: 'whistle', label: 'Whistle', desc: '240 MB • EU' }
                      ].map((m) => (
                        <button
                          key={m.id}
                          onClick={() => handleSelectModel(m.id)}
                          className={`p-2 rounded-xl border text-left transition-all ${
                            modelSize === m.id
                              ? isDark
                                ? 'bg-indigo-500/15 border-indigo-500/50 text-indigo-200'
                                : 'bg-stone-900 border-stone-900 text-white'
                              : isDark
                              ? 'bg-zinc-900/70 border-zinc-800 text-zinc-400 hover:border-zinc-700'
                              : 'bg-white border-stone-200 text-stone-600 hover:border-stone-300'
                          }`}
                        >
                          <div className="text-xs font-semibold">{m.label}</div>
                          <div className="text-[10px] opacity-70">{m.desc}</div>
                        </button>
                      ))}
                    </div>
                  </div>

                  {/* Setting 3: Speed vs. Accuracy Slider */}
                  <div className="space-y-2">
                    <div className="flex items-center justify-between text-xs">
                      <span className="font-medium">Speed vs. accuracy</span>
                      <span className={`font-mono text-[11px] ${isDark ? 'text-zinc-400' : 'text-stone-500'}`}>
                        {speedAccuracy < 35 ? 'Fast' : speedAccuracy > 70 ? 'Precise' : 'Balanced'}
                      </span>
                    </div>
                    <input
                      type="range"
                      min="10"
                      max="95"
                      value={speedAccuracy}
                      onChange={(e) => setSpeedAccuracy(Number(e.target.value))}
                      className="w-full accent-indigo-500 cursor-pointer h-1.5 rounded-lg"
                    />
                    <div className={`flex justify-between text-[10px] ${isDark ? 'text-zinc-500' : 'text-stone-400'}`}>
                      <span>Lower latency</span>
                      <span>Higher accuracy</span>
                    </div>
                  </div>

                  {/* Setting 4: Language */}
                  <div className="space-y-1.5">
                    <label className="text-xs font-medium block">Language</label>
                    <select
                      value={language}
                      onChange={(e) => setLanguage(e.target.value)}
                      className={`w-full px-3 py-2 rounded-xl border text-xs font-medium focus:outline-none cursor-pointer ${
                        isDark
                          ? 'bg-zinc-900 border-zinc-800 text-zinc-200'
                          : 'bg-white border-stone-200 text-stone-800'
                      }`}
                    >
                      <option value="English (US)">English (US)</option>
                      <option value="English (UK)">English (UK)</option>
                      <option value="German (Deutsch)">German (Deutsch)</option>
                      <option value="Spanish (Español)">Spanish (Español)</option>
                      <option value="Japanese (日本語)" disabled={modelSize === 'whistle'}>
                        Japanese (日本語){modelSize === 'whistle' ? ' — Unsupported by Whistle' : ''}
                      </option>
                    </select>
                  </div>

                  {/* Setting 5: Show grey draft words toggle */}
                  <div className="flex items-center justify-between pt-1">
                    <div>
                      <div className="text-xs font-medium">Show grey draft words</div>
                      <div className={`text-[11px] ${isDark ? 'text-zinc-500' : 'text-stone-400'}`}>
                        Preview tentative words live
                      </div>
                    </div>
                    <button
                      role="switch"
                      aria-checked={showDraftWords}
                      onClick={() => setShowDraftWords((prev) => !prev)}
                      className={`w-10 h-5.5 rounded-full p-0.5 transition-colors flex items-center ${
                        showDraftWords
                          ? 'bg-indigo-500 justify-end'
                          : isDark
                          ? 'bg-zinc-700 justify-start'
                          : 'bg-stone-300 justify-start'
                      }`}
                    >
                      <span className="w-4 h-4 rounded-full bg-white shadow-sm block" />
                    </button>
                  </div>

                  {/* Setting 6: Where the text goes */}
                  <div className="space-y-2 pt-1">
                    <label className="text-xs font-medium block">Where text goes</label>
                    <div className="space-y-1.5">
                      {[
                        { id: 'window', label: 'This window', icon: AppWindow },
                        { id: 'clipboard', label: 'Copy to clipboard', icon: Clipboard },
                        { id: 'active_app', label: 'Type into active app', icon: Monitor }
                      ].map((dest) => {
                        const Icon = dest.icon;
                        const active = outputTarget === dest.id;
                        return (
                          <button
                            key={dest.id}
                            onClick={() => setOutputTarget(dest.id)}
                            className={`w-full flex items-center justify-between px-3 py-2 rounded-xl border text-xs transition-all ${
                              active
                                ? isDark
                                  ? 'bg-zinc-800/90 border-zinc-700 text-zinc-100'
                                  : 'bg-white border-stone-300 text-stone-900 shadow-xs'
                                : isDark
                                ? 'bg-transparent border-zinc-800/70 text-zinc-400 hover:bg-zinc-900/50'
                                : 'bg-transparent border-stone-200/70 text-stone-600 hover:bg-white/60'
                            }`}
                          >
                            <span className="flex items-center gap-2">
                              <Icon className="w-3.5 h-3.5 opacity-75" />
                              <span>{dest.label}</span>
                            </span>
                            {active && <Check className="w-3.5 h-3.5 text-indigo-500" />}
                          </button>
                        );
                      })}
                    </div>
                  </div>
                </aside>
              )}
            </div>

            {/* Bottom Diagnostics Strip */}
            <div
              className={`px-5 py-3 border-t flex flex-wrap items-center justify-between gap-4 text-xs ${
                isDark
                  ? 'border-zinc-800/80 bg-zinc-950/60 text-zinc-400'
                  : 'border-stone-200/80 bg-stone-100/70 text-stone-600'
              }`}
            >
              {/* Numeric Metrics: Delay, Speed, Stability */}
              <div className="flex items-center gap-5 sm:gap-7">
                <div className="flex items-center gap-2">
                  <span
                    className={`w-2 h-2 rounded-full transition-colors ${
                      dictationState !== 'listening'
                        ? isDark
                          ? 'bg-zinc-700'
                          : 'bg-stone-300'
                        : vadState === 'speech'
                        ? 'bg-sky-400'
                        : 'bg-zinc-500'
                    }`}
                  />
                  <span>VAD:</span>
                  <span className={`font-mono font-medium ${isDark ? 'text-zinc-200' : 'text-stone-900'}`}>
                    {dictationState !== 'listening'
                      ? '—'
                      : vadState === 'speech'
                      ? 'Speech'
                      : 'Silence'}
                  </span>
                </div>

                <div className="flex items-center gap-2">
                  <Activity className="w-3.5 h-3.5 text-indigo-400" />
                  <span>Delay:</span>
                  <span className={`font-mono font-medium ${isDark ? 'text-zinc-200' : 'text-stone-900'}`}>
                    {dictationState === 'listening' ? `${telemetry.delayMs} ms` : '—'}
                  </span>
                </div>

                <div className="flex items-center gap-2">
                  <span>Speed:</span>
                  <span className={`font-mono font-medium ${isDark ? 'text-zinc-200' : 'text-stone-900'}`}>
                    {dictationState === 'listening' ? `${telemetry.wpm} wpm` : '—'}
                  </span>
                </div>

                <div className="flex items-center gap-2">
                  <span>Stability:</span>
                  <span className={`font-mono font-medium ${isDark ? 'text-zinc-200' : 'text-stone-900'}`}>
                    {telemetry.stability}%
                  </span>
                </div>
              </div>

              {/* Mini Timeline of Word Appearance vs Confirmation */}
              <div className="flex items-center gap-3">
                <span className="text-[11px] opacity-75 hidden sm:inline">
                  Word lifecycle timeline:
                </span>
                <div
                  className={`flex items-center gap-1 px-2.5 py-1 rounded-lg border h-6 min-w-[150px] ${
                    isDark ? 'bg-zinc-900/90 border-zinc-800' : 'bg-white border-stone-200'
                  }`}
                  title="Grey ticks: word appeared | Emerald/Indigo ticks: word confirmed"
                >
                  {telemetry.events.length === 0 ? (
                    <span className="text-[10px] opacity-40">Waiting for stream...</span>
                  ) : (
                    telemetry.events.slice(-24).map((ev) => (
                      <span
                        key={ev.id}
                        className={`w-1 rounded-full transition-all ${
                          ev.type === 'confirm'
                            ? 'h-3.5 bg-emerald-500'
                            : isDark
                            ? 'h-2 bg-zinc-600'
                            : 'h-2 bg-stone-300'
                        }`}
                      />
                    ))
                  )}
                </div>
              </div>
            </div>
          </div>
        )}

        {/* ===================================================================== */}
        {/* 2. QUIET MODE (FLOATING BAR ONLY) & 3. HIDDEN MODE CONTEXT CARD       */}
        {/* ===================================================================== */}
        {interfaceMode !== 'full' && (
          <div className="max-w-md w-full text-center space-y-5 animate-fadeIn">
            <div
              className={`p-6 rounded-2xl border backdrop-blur-md transition-all ${
                isDark
                  ? 'bg-zinc-900/50 border-zinc-800/80 text-zinc-300'
                  : 'bg-white/70 border-stone-200/80 text-stone-700'
              }`}
            >
              <div className="inline-flex items-center justify-center w-10 h-10 rounded-xl mb-3 bg-indigo-500/10 text-indigo-400">
                {interfaceMode === 'floating' ? (
                  <Layers className="w-5 h-5" />
                ) : (
                  <EyeOff className="w-5 h-5" />
                )}
              </div>

              <h2 className={`text-base font-semibold ${isDark ? 'text-zinc-100' : 'text-stone-900'}`}>
                {interfaceMode === 'floating' ? 'Quiet Mode Active' : 'Interface Fully Hidden'}
              </h2>

              <p className={`text-xs mt-1.5 leading-relaxed ${isDark ? 'text-zinc-400' : 'text-stone-500'}`}>
                {interfaceMode === 'floating'
                  ? 'The main window is tucked away. Drag or resize the floating capsule near the bottom of your screen, or adjust its quiet behaviors below.'
                  : 'Zero on-screen chrome. Dictation runs silently in the background with brief toast alerts when starting or stopping.'}
              </p>

              {/* Quiet Mode Controls (when in floating bar mode) */}
              {interfaceMode === 'floating' && (
                <div
                  className={`mt-5 pt-4 border-t grid grid-cols-2 gap-2.5 text-left text-xs ${
                    isDark ? 'border-zinc-800' : 'border-stone-200'
                  }`}
                >
                  <button
                    onClick={() => {
                      setAutoHideSilence((prev) => !prev);
                      setIsSilentFaded(false);
                    }}
                    className={`p-2.5 rounded-xl border flex items-center justify-between transition-colors ${
                      autoHideSilence
                        ? isDark
                          ? 'bg-indigo-500/15 border-indigo-500/40 text-indigo-200'
                          : 'bg-indigo-50 border-indigo-200 text-indigo-900'
                        : isDark
                        ? 'bg-zinc-900 border-zinc-800 text-zinc-400'
                        : 'bg-stone-50 border-stone-200 text-stone-600'
                    }`}
                  >
                    <span>Auto-hide silence</span>
                    <span className="font-mono text-[10px]">{autoHideSilence ? 'ON' : 'OFF'}</span>
                  </button>

                  <button
                    onClick={() => setClickThrough((prev) => !prev)}
                    className={`p-2.5 rounded-xl border flex items-center justify-between transition-colors ${
                      clickThrough
                        ? isDark
                          ? 'bg-amber-500/15 border-amber-500/40 text-amber-200'
                          : 'bg-amber-50 border-amber-200 text-amber-900'
                        : isDark
                        ? 'bg-zinc-900 border-zinc-800 text-zinc-400'
                        : 'bg-stone-50 border-stone-200 text-stone-600'
                    }`}
                  >
                    <span className="flex items-center gap-1.5">
                      <MousePointerClick className="w-3.5 h-3.5" />
                      Click-through
                    </span>
                    <span className="font-mono text-[10px]">{clickThrough ? 'ON' : 'OFF'}</span>
                  </button>
                </div>
              )}

              {/* Quick Actions to Restore or Toggle */}
              <div className="mt-5 flex items-center justify-center gap-2.5">
                <button
                  onClick={toggleDictation}
                  className={`px-3.5 py-2 rounded-xl text-xs font-medium transition-colors ${
                    dictationState === 'listening'
                      ? 'bg-rose-500 hover:bg-rose-600 text-white'
                      : 'bg-emerald-600 hover:bg-emerald-500 text-white'
                  }`}
                >
                  {dictationState === 'listening' ? 'Pause (⌥ Space)' : 'Resume (⌥ Space)'}
                </button>

                <button
                  onClick={() => changeInterfaceMode('full')}
                  className={`px-3.5 py-2 rounded-xl border text-xs font-medium transition-colors ${
                    isDark
                      ? 'bg-zinc-800 hover:bg-zinc-700 border-zinc-700 text-zinc-100'
                      : 'bg-white hover:bg-stone-100 border-stone-300 text-stone-800'
                  }`}
                >
                  Open Test Window (⌥⇧ D)
                </button>
              </div>
            </div>
          </div>
        )}
      </main>

      {/* ===================================================================== */}
      {/* QUIET MODE FLOATING CAPSULE BAR (Anchored near bottom, draggable)      */}
      {/* ===================================================================== */}
      {interfaceMode === 'floating' && (
        <div
          style={{
            transform: `translate(${barPosition.x}px, ${barPosition.y}px)`,
            width: `${barWidth}px`,
            maxWidth: 'calc(100vw - 2rem)'
          }}
          onMouseEnter={() => {
            lastActivityRef.current = Date.now();
            setIsSilentFaded(false);
          }}
          className={`fixed bottom-8 left-1/2 -ml-[260px] z-30 rounded-full border backdrop-blur-xl shadow-2xl transition-opacity duration-500 flex items-center justify-between px-3.5 py-2.5 gap-3 ${
            clickThrough ? 'pointer-events-none ring-2 ring-amber-400/40' : 'pointer-events-auto'
          } ${isSilentFaded ? 'opacity-25 hover:opacity-100' : 'opacity-100'} ${
            isDark
              ? 'bg-zinc-900/90 border-zinc-700/80 shadow-black/60'
              : 'bg-white/90 border-stone-300/90 shadow-stone-400/30'
          }`}
          // Center offset dynamically matches half of barWidth
          ref={(el) => {
            if (el) {
              el.style.marginLeft = `-${Math.min(barWidth, window.innerWidth - 32) / 2}px`;
            }
          }}
        >
          {/* Drag Handle + Recording Dot */}
          <div
            onMouseDown={startBarDrag}
            title="Drag floating bar"
            className="flex items-center gap-2 cursor-grab active:cursor-grabbing shrink-0 pl-1"
          >
            <GripHorizontal className="w-3.5 h-3.5 opacity-40" />
            <span
              className={`w-2.5 h-2.5 rounded-full transition-all ${
                dictationState === 'listening'
                  ? vadState === 'silence'
                    ? isDark
                      ? 'bg-zinc-500'
                      : 'bg-stone-400'
                    : 'bg-rose-500 animate-pulse shadow-[0_0_8px_rgba(244,63,94,0.75)]'
                  : dictationState === 'paused'
                  ? 'bg-amber-400'
                  : 'bg-zinc-500'
              }`}
            />
            {dictationState === 'listening' && vadState === 'silence' && (
              <span
                className={`text-[10px] font-mono px-1.5 py-0.5 rounded ${
                  isDark ? 'bg-zinc-800 text-zinc-400' : 'bg-stone-100 text-stone-500'
                }`}
              >
                VAD: Silence
              </span>
            )}
          </div>

          {/* Latest Line of Text + Faded Draft Tail */}
          <div className="flex-1 overflow-hidden whitespace-nowrap text-ellipsis text-sm flex items-center justify-end gap-1.5 mask-fade-left">
            {floatingLineData.recentConfirmed || floatingLineData.draftTail ? (
              <div className="truncate">
                <span className={isDark ? 'text-zinc-100' : 'text-stone-900'}>
                  {floatingLineData.recentConfirmed}
                </span>
                {floatingLineData.draftTail && (
                  <span className={`ml-1.5 ${isDark ? 'text-zinc-500' : 'text-stone-400'}`}>
                    {floatingLineData.draftTail}
                  </span>
                )}
              </div>
            ) : (
              <span className={`text-xs italic ${isDark ? 'text-zinc-500' : 'text-stone-400'}`}>
                {dictationState === 'listening' ? 'Listening...' : 'Paused — press ⌥ Space'}
              </span>
            )}
          </div>

          {/* Quick Expand & Resize Handle */}
          <div className="flex items-center gap-1.5 shrink-0">
            {clickThrough && (
              <span className="text-[10px] font-mono px-1.5 py-0.5 rounded bg-amber-500/20 text-amber-400">
                Click-through
              </span>
            )}
            <button
              onClick={() => changeInterfaceMode('full')}
              title="Expand to full window"
              className={`p-1 rounded-full transition-colors ${
                isDark ? 'hover:bg-zinc-800 text-zinc-400' : 'hover:bg-stone-100 text-stone-500'
              }`}
            >
              <Eye className="w-3.5 h-3.5" />
            </button>

            {/* Right-edge Resize Grip */}
            <div
              onMouseDown={startBarResize}
              title="Drag horizontally to resize"
              className="w-2 h-4 cursor-ew-resize flex items-center justify-center opacity-40 hover:opacity-90"
            >
              <div className="w-0.5 h-3 bg-current rounded-full" />
            </div>
          </div>
        </div>
      )}

      {/* ===================================================================== */}
      {/* SHORT TRANSIENT NOTIFICATION TOAST (For Hidden Mode / State Changes)  */}
      {/* ===================================================================== */}
      {toastMessage && (
        <div
          className={`fixed top-14 right-5 z-50 flex items-center gap-3 px-4 py-3 rounded-2xl border shadow-xl backdrop-blur-xl transition-all duration-300 ${
            isDark
              ? 'bg-zinc-900/95 border-zinc-800 text-zinc-100'
              : 'bg-white/95 border-stone-200 text-stone-900'
          }`}
        >
          <span
            className={`w-2.5 h-2.5 rounded-full shrink-0 ${
              dictationState === 'listening' ? 'bg-emerald-500 animate-pulse' : 'bg-amber-400'
            }`}
          />
          <div>
            <div className="text-xs font-semibold">{toastMessage.title}</div>
            <div className={`text-[11px] ${isDark ? 'text-zinc-400' : 'text-stone-500'}`}>
              {toastMessage.subtitle}
            </div>
          </div>
        </div>
      )}
    </div>
  );
}