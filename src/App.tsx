import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import "./App.css";

type Transcript = {
  text: string;
  language: string;
  ttft_ms: number;
  decode_tps: number;
  raw: string;
  stderr: string;
};

function App() {
  const [result, setResult] = useState<Transcript | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  async function testFixture() {
    setBusy(true);
    setError("");
    try {
      setResult(await invoke<Transcript>("transcribe_fixture"));
    } catch (err) {
      setResult(null);
      setError(String(err));
    } finally {
      setBusy(false);
    }
  }

  return (
    <main className="container">
      <h1>Whistle Fixture Smoke Test</h1>
      <button type="button" onClick={testFixture} disabled={busy}>
        {busy ? "Running..." : "Test Whistle Fixture"}
      </button>

      {error && (
        <pre role="alert" style={{ textAlign: "left", whiteSpace: "pre-wrap" }}>
          {error}
        </pre>
      )}

      {result && (
        <section aria-live="polite" style={{ textAlign: "left" }}>
          <h2>Transcript</h2>
          <p style={{ fontSize: "1.25rem" }}>
            {result.text || "No speech recognised. The transcript is empty."}
          </p>
          <p>
            Language: {result.language || "unknown"} | TTFT:{" "}
            {result.ttft_ms.toFixed(1)} ms | Decode: {result.decode_tps.toFixed(1)}{" "}
            tokens/s
          </p>
          <details>
            <summary>Raw JSON</summary>
            <pre style={{ whiteSpace: "pre-wrap" }}>{result.raw}</pre>
            {result.stderr && (
              <pre style={{ whiteSpace: "pre-wrap" }}>{result.stderr}</pre>
            )}
          </details>
        </section>
      )}
    </main>
  );
}

export default App;
