import React, { useEffect, useId, useState } from "react";
import mermaid from "mermaid";

let mermaidInitialized = false;

function ensureMermaidInit() {
  if (mermaidInitialized) return;
  mermaidInitialized = true;
  mermaid.initialize({
    startOnLoad: false,
    securityLevel: "strict",
    theme: "dark",
    fontFamily: "inherit",
  });
}

interface MermaidDiagramProps {
  source: string;
}

export const MermaidDiagram: React.FC<MermaidDiagramProps> = ({ source }) => {
  const reactId = useId().replace(/:/g, "");
  const [svg, setSvg] = useState<string>("");
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let cancelled = false;
    ensureMermaidInit();
    const renderId = `handy-mmd-${reactId}-${Date.now()}`;
    mermaid
      .render(renderId, source)
      .then((res) => {
        if (!cancelled) {
          setSvg(res.svg);
          setError(null);
        }
      })
      .catch((err) => {
        if (!cancelled) {
          setSvg("");
          setError(err instanceof Error ? err.message : String(err));
        }
      });
    return () => {
      cancelled = true;
    };
  }, [source, reactId]);

  if (error) {
    return (
      <div className="space-y-2">
        <div className="text-xs text-danger">{error}</div>
        <pre className="whitespace-pre-wrap rounded-md border border-line-strong bg-wash p-3 text-xs font-mono overflow-x-auto">
          {source}
        </pre>
      </div>
    );
  }

  return (
    <div
      className="voice-diagram-svg rounded-lg border border-line-strong bg-black/20 p-3 overflow-x-auto"
      dangerouslySetInnerHTML={{ __html: svg }}
    />
  );
};
