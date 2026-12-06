# Whistle Dictation — UML diagrams

A model of the app as it stands in this repository: a Tauri 2 shell (`src-tauri/`) around a React 19 + TypeScript front end (`src/`), Windows only.

Everything below is derived from the code: `src-tauri/src/lib.rs`, `live.rs`, `agreement.rs`, `sanitize.rs`, `typing.rs`, `src/App.tsx`, `tauri.conf.json` and `capabilities/default.json`. Diagrams are Mermaid, so GitHub and VS Code's Markdown preview render them.

| # | Diagram | Shows |
| --- | --- | --- |
| 1 | Component | The processes, threads and files the app touches at run time |
| 2 | Class | Rust structs and enums behind the commands and events |
| 3 | Class | Front-end types and component state |
| 4 | Sequence | A live dictation session, start to stop |
| 5 | Sequence | File and fixture transcription |
| 6 | State machine | VAD and utterance lifecycle |
| 7 | Activity | LocalAgreement-2 |
| 8 | Use case | What the user can do, and what the app needs from Windows |

---

## 1. Component diagram

The WebView runs the UI; all speech work is in Rust. `cactus.exe` is a one-shot child process, so every decode reloads the model. Windows-only pieces (`SendInput`, `GetAsyncKeyState`, the global shortcut) are isolated in `typing.rs` and `live.rs`.

```mermaid
graph TB
    subgraph FE["Front end — React 19 + TypeScript, inside WebView2"]
        APP["App.tsx<br/>view state, invoke calls, event listeners"]
        MAIN["main.tsx<br/>mounts App"]
        CSS["App.css<br/>light and dark themes"]
        API["@tauri-apps/api<br/>invoke and listen"]
        DLG["@tauri-apps/plugin-dialog<br/>WAV picker"]
    end

    subgraph CORE["Tauri 2 core — Rust"]
        LIB["lib.rs<br/>Builder, plugins, invoke_handler, runner call"]
        LIVE["live.rs<br/>cpal capture, rubato resample, VAD, ticks, decoder"]
        AGR["agreement.rs<br/>LocalAgreement-2"]
        SAN["sanitize.rs<br/>punctuation cleanup"]
        TYP["typing.rs<br/>SendInput typing"]
        CAP["capabilities/default.json<br/>window main: core, opener, dialog"]
    end

    subgraph HOST["Windows host"]
        MIC["Default input device<br/>cpal over WASAPI"]
        RUNNER["cactus.exe"]
        MODEL["whistle.cact"]
        U32["user32<br/>SendInput, GetAsyncKeyState"]
        HOT["Global shortcut<br/>Alt+Space"]
        FOCUS["App with keyboard focus"]
    end

    subgraph DISK["File system"]
        TMP["temp dir<br/>whistle_live_PID.wav"]
        DBG["app data dir<br/>com.whistle.dictation/debug_audio"]
        FIX["fixtures/test_16k_mono.wav"]
        VEN["vendor/cactus"]
    end

    MAIN --> APP
    APP --> CSS
    APP -->|invoke command| API
    API --> DLG
    DLG -->|open WAV| APP
    API -->|IPC| LIB
    LIB -->|emit event| API
    API -->|listen| APP

    LIB --> LIVE
    LIB --> AGR
    LIB --> SAN
    LIB --> TYP
    LIVE --> AGR
    LIVE --> SAN
    LIVE --> TYP
    CAP -.->|permissions| LIB

    LIVE -->|build_input_stream| MIC
    MIC -->|f32 or i16 frames| LIVE
    LIVE -->|write window WAV| TMP
    LIVE -->|debug copy| DBG
    LIVE -->|Command output| RUNNER
    LIB -->|Command output| RUNNER
    RUNNER -->|reads| MODEL
    RUNNER -.->|loaded from| VEN
    LIB -->|fixture path| FIX

    HOT -->|ShortcutState::Pressed| LIVE
    LIVE -->|GetAsyncKeyState poll| U32
    TYP -->|SendInput| U32
    U32 -->|keystrokes| FOCUS
```

---

## 2. Class diagram — Rust backend

`LiveState` is the Tauri managed state: a channel slot plus runtime flags shared with the pipeline and decoder threads. `Job` and `TickEvent` are the internal and external halves of one decode.

```mermaid
classDiagram
    direction LR

    class LiveState {
        <<struct, Tauri managed state>>
        -running : Arc~AtomicBool~
        -debug_audio : Arc~AtomicBool~
        -inject : Arc~AtomicBool~
        -input_stopped : AtomicBool
        +allow_commas : AtomicBool
        -tx : Mutex
        +new() LiveState
    }

    class Capture {
        <<struct>>
        -stream : cpal Stream
        -info : LiveInfo
        -resampler : Option
        -pool : Sender~Vec~f32~~
    }

    class Pipeline {
        <<struct>>
        -app : AppHandle
        -jobs : Sender~Job~
        -in_flight : Arc~AtomicUsize~
        -state : VadState
        -floor : f32
        -rms : f32
        -preroll : Vec~i16~
        -buf : Vec~i16~
        -utterance : u64
        -silence_run : usize
        -last_speech_ms : u64
        -tick : u64
        -last_tick : Instant
        -xruns : u32
        +new() Pipeline
        +on_frame(frame)
        +maybe_tick()
        -start_utterance()
        -end_utterance()
        -cut_window()
        -send_job(final_flush)
    }

    class Job {
        <<struct>>
        +tick : u64
        +utterance : u64
        +samples : Vec~i16~
        +final_flush : bool
        +queued_ticks : u32
        +rms_level : f32
        +vad_state : VadState
        +xruns : u32
        +speech_end_ms : u64
    }

    class VadState {
        <<enumeration>>
        Silence
        Speaking
        Hangover
    }

    class Event {
        <<enumeration, internal channel>>
        Audio
        Xrun
        Error
        Stop
    }

    class TickEvent {
        <<struct, emitted as live-tick>>
        +tick : u64
        +utterance : u64
        +sample_rate : u32
        +rms_level : f32
        +vad_state : VadState
        +window_sec : f32
        +xruns : u32
        +speech_end_ms : u64
        +process_ms : u64
        +queued_ticks : u32
        +ttft_ms : f64
        +decode_tps : f64
        +raw_text : String
        +lcp_len : usize
        +committed_count : usize
        +committed_new : usize
        +tentative_count : usize
        +final_flush : bool
        +confirmed_text : String
        +tentative_text : String
        +debug_wav : String
    }

    class LevelEvent {
        <<struct, emitted as live-level>>
        +rms_level : f32
        +vad_state : VadState
    }

    class StateEvent {
        <<struct, emitted as live-state>>
        +running : bool
    }

    class XrunEvent {
        <<struct, emitted as live-xrun>>
        +total : u32
    }

    class LiveInfo {
        <<struct, returned by live_start>>
        +device : String
        +input_rate : u32
        +channels : u16
        +sample_format : String
        +sample_rate : u32
        +buffer : String
    }

    class DebugConfig {
        <<struct, returned by live_debug_config>>
        +enabled : bool
        +dir : String
    }

    class DebugSink {
        <<struct>>
        -enabled : Arc~AtomicBool~
        -dir : PathBuf
    }

    class Agreement {
        <<struct>>
        -prev : Vec~String~
        -confirmed : Vec~String~
        +new() Agreement
        +confirmed_text() String
        +update(hypothesis, final_flush) Step
    }

    class Step {
        <<struct>>
        +lcp_len : usize
        +new_confirmed : Vec~String~
        +tentative : Vec~String~
        +committed_count : usize
    }

    class RunnerOutput {
        <<struct, deserialized from cactus.exe>>
        +text : String
        +language : String
        +ttft_ms : f64
        +decode_tps : f64
    }

    class TranscriptResult {
        <<struct, returned by file commands>>
        +text : String
        +runner_text : String
        +language : String
        +ttft_ms : f64
        +decode_tps : f64
        +raw : String
        +stderr : String
    }

    class WavFormat {
        <<struct>>
        +tag : u16
        +channels : u16
        +rate : u32
        +bits : u16
    }

    class HotkeyStatus {
        <<struct, Tauri managed state>>
        +0 : Option~String~
    }

    class Input {
        <<struct, Win32 layout>>
        +kind : u32
        +ki : KeybdInput
        +_pad : u8 array
    }

    class KeybdInput {
        <<struct>>
        +w_vk : u16
        +w_scan : u16
        +dw_flags : u32
        +time : u32
        +dw_extra_info : usize
    }

    LiveState "1" --> "0..1" Event : tx slot
    LiveState ..> DebugSink : clones flags into
    Capture --> LiveInfo : reports
    Pipeline --> Event : consumes
    Pipeline ..> Job : sends every 2 s and on flush
    Pipeline --> VadState : tracks
    Job --> VadState : carries
    LevelEvent --> VadState
    TickEvent --> VadState
    DebugSink ..> TickEvent : debug_wav path
    Agreement ..> Step : returns
    RunnerOutput ..> TranscriptResult : parsed into
    Input --> KeybdInput
    HotkeyStatus ..> LiveState : both managed by lib.rs run
```

---

## 3. Class diagram — front end

`App` owns all UI state; the backend is reached only through `invoke` and the six `listen` subscriptions registered once in `useEffect`.

```mermaid
classDiagram
    direction LR

    class App {
        <<function component>>
        -theme : Theme
        -mode : ViewMode
        -settingsOpen : bool
        -model : Model
        -language : string
        -showDrafts : bool
        -allowCommas : bool
        -destination : Destination
        -typingStatus : string
        -textView : TextView
        -live : bool
        -liveInfo : LiveInfo
        -level : number
        -vad : VadState
        -ticks : TickEvent[]
        -segments : Segment[]
        -busy : string or null
        -result : TranscriptResult
        -audioPath : string
        -error : string
        -hotkeyError : string
        -xruns : number
        -debugAudio : DebugConfig
        -pill : point
        -dragOrigin : drag or null
        +toggleLive()
        +runFile(source, request)
        +testFixture()
        +pickAudioFile()
        +clearAll()
        +chooseDestination(value)
        +setCommas(enabled)
        +setDebugEnabled(enabled)
        +startDrag(e)
        +moveDrag(e)
        +endDrag()
        +nudgePill(e)
    }

    class StatusChip {
        <<function component>>
        +status : Status
    }

    class Segmented {
        <<generic function component>>
        +label : string
        +options : value and label pairs
        +value : T
        +onChange(v)
    }

    class Segment {
        <<type>>
        +id : number
        +confirmed : string
        +tentative : string
        +raw : string
        +start : number
        +speechEnd : number
        +session : number
    }

    class TickEvent {
        <<type, mirrors live-tick>>
        +tick : number
        +utterance : number
        +sample_rate : number
        +rms_level : number
        +vad_state : VadState
        +window_sec : number
        +xruns : number
        +speech_end_ms : number
        +process_ms : number
        +debug_wav : string
        +queued_ticks : number
        +ttft_ms : number
        +decode_tps : number
        +raw_text : string
        +lcp_len : number
        +committed_count : number
        +committed_new : number
        +tentative_count : number
        +final_flush : boolean
        +confirmed_text : string
        +tentative_text : string
    }

    class TranscriptResult {
        <<type>>
        +text : string
        +language : string
        +ttft_ms : number
        +decode_tps : number
        +raw : string
        +stderr : string
    }

    class LiveInfo {
        <<type>>
        +device : string
        +input_rate : number
        +channels : number
        +sample_format : string
        +sample_rate : number
        +buffer : string
    }

    class DebugConfig {
        <<type>>
        +enabled : boolean
        +dir : string
    }

    class Status {
        <<union type>>
        Ready
        Listening
        Speaking
        VAD Silence
        Transcribing
        Error
    }

    class VadState {
        <<union type>>
        silence
        speaking
        hangover
    }

    class ViewMode {
        <<union type>>
        full
        floating
        hidden
    }

    class Destination {
        <<union type>>
        window
        active_app
    }

    class Theme {
        <<union type>>
        light
        dark
    }

    class Model {
        <<union type>>
        tiny
        base
        whistle
    }

    class TextView {
        <<union type>>
        stabilized
        raw
    }

    class joinBreak {
        <<function>>
        +joinBreak(prev, next) space or paragraph
    }

    App --> StatusChip : header status
    App --> Segmented : mode, theme, text view
    App --> Segment : renders transcript
    App --> TickEvent : inspector and tick log
    App --> TranscriptResult : file run diagnostics
    App --> LiveInfo : telemetry
    App --> DebugConfig : settings folder
    App --> Status : derives
    App --> VadState : from live-level
    App --> ViewMode : early return per mode
    App --> Destination : settings
    App --> Theme : root data-theme
    App --> Model : settings list
    App --> TextView : inspector
    App --> joinBreak : between segments
```

---

## 4. Sequence diagram — live dictation session

`live_start` resolves only after the pipeline answers on its ready channel, so the UI's `liveInfo` is never set for a session that failed. The hotkey path starts the same pipeline with `language = None`, which means auto-detect.

```mermaid
sequenceDiagram
    autonumber
    actor U as User
    participant HK as Global shortcut plugin
    participant UI as React App
    participant S as LiveState
    participant P as pipeline thread
    participant A as cpal audio callback
    participant D as decoder thread
    participant R as cactus.exe
    participant G as agreement.rs
    participant T as typing.rs

    U->>HK: Alt+Space, pressed
    HK->>S: toggle_from_hotkey, reads running
    alt not running
        HK->>P: spawn pipeline_thread, language None
    else already running
        HK->>S: request_stop, sends Event::Stop
    end

    P->>A: setup_capture, build_input_stream, play
    A-->>P: Event::Audio, mono f32 from the pool
    P-->>S: ready Ok(LiveInfo), running set
    S-->>UI: live_start resolves, live-state running true
    P->>P: spawn stop_on_input watcher, 30 ms poll

    loop every audio callback
        A-->>P: Event::Audio
        P->>P: rubato to 16 kHz, 30 ms frames, VAD and pre-roll
        P-->>UI: live-level, about 11 per second
    end

    loop every 2 s while speaking
        P->>P: maybe_tick, skipped while a decode is in flight
        P->>D: Job with samples and final_flush false
        D->>D: write_wav16 to temp file or debug copy
        D->>R: cactus.exe --model whistle.cact --audio window --threads 2
        R-->>D: one JSON line with text, ttft_ms, decode_tps
        D->>D: sanitize_transcript_text with the comma flag
        D->>G: update hypothesis, final_flush
        G-->>D: Step with lcp_len, new_confirmed, tentative
        D-->>UI: live-tick
        alt inject on, not stopped by input, own window not focused
            D->>T: type_text, newly confirmed words
            T-->>D: Ok or Windows privilege error
            D-->>UI: live-typing typed, skipped or failed
        end
    end

    U->>HK: Alt+Space again
    HK->>S: request_stop
    S->>P: Event::Stop
    P->>P: end_utterance, final flush job
    P->>D: Job with final_flush true
    D->>G: update with final flush confirms the rest
    D-->>UI: live-tick with final_flush true
    P-->>UI: live-state running false, stream dropped
    D->>D: removes the temp WAV
```

A key press or click in any app is picked up by `stop_on_input` through `GetAsyncKeyState`. It sets `input_stopped` before stopping, so the final flush still lands in the panel but is not typed into the window the user just moved to.

---

## 5. Sequence diagram — file and fixture transcription

Both commands share `run_whistle`. Only the file path validates the WAV header first, and only the fixture uses a compile-time path with no timeouts.

```mermaid
sequenceDiagram
    autonumber
    actor U as User
    participant UI as React App
    participant DLG as dialog plugin
    participant L as lib.rs command
    participant B as spawn_blocking
    participant W as WAV validator
    participant R as cactus.exe
    participant SA as sanitize.rs

    U->>UI: Transcribe Audio File...
    UI->>DLG: open, WAV filter
    DLG-->>UI: path or null
    UI->>L: invoke transcribe_audio_file with path and language
    L->>L: commas_enabled from LiveState
    L->>B: spawn_blocking
    B->>W: read_wav_format, RIFF header and fmt chunk only
    alt not 16 kHz mono 16-bit PCM
        W-->>UI: error string, runner never starts
    else valid
        B->>R: cactus.exe --model whistle.cact --audio path, optional language
        R-->>B: JSON line on stdout, stderr captured
        alt exit status is failure
            B-->>UI: error with status and stderr
        else parse failed
            B-->>UI: error with the raw stdout
        else parsed
            B->>SA: sanitize_transcript_text with the comma flag
            SA-->>B: clean text plus runner_text kept raw
            B-->>UI: TranscriptResult, busy cleared
            UI->>UI: one Segment, new session paragraph
        end
    end

    U->>UI: Test Whistle Fixture
    UI->>L: invoke transcribe_fixture
    L->>B: spawn_blocking
    B->>R: cactus.exe on fixtures/test_16k_mono.wav, no language
    R-->>B: JSON line
    B-->>UI: TranscriptResult with raw and stderr for diagnostics
```

---

## 6. State machine — VAD and utterance lifecycle

The VAD is a level gate over a slow noise floor, not a model. Three states drive whether a tick is sent. A long pause ends the utterance; a short one only pauses ticks and keeps the context.

```mermaid
stateDiagram-v2
    [*] --> Silence

    Silence --> Speaking : speech frame, start_utterance with pre-roll
    Silence --> Silence : rms below floor times 3, floor tracks 0.95 old plus 0.05 new

    Speaking --> Hangover : silence frame, silence_run starts
    Hangover --> Speaking : speech frame, silence_run reset
    Hangover --> Hangover : silence, ticks pause after 550 ms

    Hangover --> Silence : silence_run reaches 1.7 s, final flush, agreement resets
    Speaking --> Speaking : buffer reaches 30 s, cut_window, utterance plus 1

    note right of Speaking
        A tick job is sent every 2 s
        while a decode is not in flight.
    end note

    note right of Silence
        Pre-roll keeps 400 ms before speech.
        The tail of the last utterance seeds it.
    end note
```

---

## 7. Activity — LocalAgreement-2

Each tick re-decodes the whole utterance, so a hypothesis is the full text so far. Confirmed words never change; the newest agreement extends the prefix, and everything after it stays tentative until a later tick or the final flush agrees.

```mermaid
flowchart TD
    A["hypothesis text from a tick"] --> B["split on whitespace into words"]
    B --> C["lcp = longest common prefix of prev and words, compared with norm"]
    C --> D{"final_flush?"}
    D -->|yes| E["end = words length"]
    D -->|no| F["end = lcp"]
    E --> G["start = confirmed length"]
    F --> G
    G --> H["new_confirmed = words from start to end"]
    H --> I["append to confirmed, never revised"]
    I --> J["tentative = words after confirmed"]
    J --> K["prev = words"]
    K --> L["Step: lcp_len, new_confirmed, tentative, committed_count"]
    L --> M["UI shows confirmed upright, tentative italic"]
    L --> N["typing sends only new_confirmed"]
    M --> A
```

---

## 8. Use case diagram

```mermaid
flowchart LR
    U(("User"))
    OS(("Windows"))
    RUN(("cactus.exe"))

    U --> UC1["Start or stop live dictation from the UI"]
    U --> UC2["Start or stop with Alt+Space from any app"]
    U --> UC3["Transcribe a WAV file"]
    U --> UC4["Run the fixture check"]
    U --> UC5["Choose language, model, destination, commas, debug audio"]
    U --> UC6["Switch Full, Floating or Hidden view"]
    U --> UC7["Read the pipeline stage inspector"]
    U --> UC8["Drag or nudge the floating bar"]

    UC2 --> OS
    UC1 --> OS
    UC3 --> RUN
    UC4 --> RUN
    UC1 --> UC9["Confirm words with LocalAgreement-2"]
    UC2 --> UC9
    UC9 --> UC10["Type confirmed words into the focused app"]
    UC10 --> OS
    UC1 --> UC11["Stop on any key or mouse press"]
    UC11 --> OS
    UC5 --> UC12["Save each decode window as debug WAV"]
    UC12 --> OS
```

---

## 9. IPC reference

Commands registered in `lib.rs` through `generate_handler!`:

| Command | Arguments | Returns | Defined in |
| --- | --- | --- | --- |
| `transcribe_fixture` | none | `Result<TranscriptResult, String>` | `lib.rs` |
| `transcribe_audio_file` | `path: String`, `language: Option<String>` | `Result<TranscriptResult, String>` | `lib.rs` |
| `hotkey_error` | none | `Option<String>` | `lib.rs` |
| `live_start` | `language: Option<String>` | `Result<LiveInfo, String>` | `live.rs` |
| `live_stop` | none | `Result<(), String>` | `live.rs` |
| `live_debug_config` | none | `Result<DebugConfig, String>` | `live.rs` |
| `live_set_debug_audio` | `enabled: bool` | none | `live.rs` |
| `live_inject_config` | none | `bool` | `live.rs` |
| `live_set_inject` | `enabled: bool` | none | `live.rs` |
| `live_commas_config` | none | `bool` | `live.rs` |
| `live_set_commas` | `enabled: bool` | none | `live.rs` |

Events emitted from Rust and consumed in `App.tsx`:

| Event | Payload | Emitted when |
| --- | --- | --- |
| `live-tick` | `TickEvent` | One decode finishes, including the final flush |
| `live-level` | `{ rms_level, vad_state }` | About 11 times per second while capturing |
| `live-state` | `{ running }` | Pipeline starts and stops, including hotkey starts |
| `live-error` | `string` | Capture, resample, decode or start failure |
| `live-xrun` | `{ total }` | Audio buffer glitch; session continues |
| `live-typing` | `string` | Typing result: `typed`, `skipped: ...`, `failed: ...` |

---

## Notes

- `TranscriptResult` in Rust also carries `runner_text` (Whistle's exact output); the front-end type declares only `raw` and `stderr`. The extra field is ignored by the UI today.
- Plugin permissions are limited to `core:default`, `opener:default` and `dialog:default` for window `main` (`capabilities/default.json`). `src-tauri/vendor/` and `fixtures/` are gitignored, so the runner paths in the diagram exist only in a working checkout.
- Not modelled because they are not built yet: tray icon, a separate always-on-top window, sentence-boundary window cuts, and a working Tiny/Base model choice. See `docs/roadmap.md`.
