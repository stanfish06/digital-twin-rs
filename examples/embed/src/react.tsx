import { DigitalTwin, type DigitalTwinElement, type TwinEvent } from "@digital-twin-rs/react";
import { useEffect, useMemo, useRef, useState } from "react";
import { createRoot } from "react-dom/client";
import doc from "./document.json";
import { LOG_SIZE, NOISY, describe } from "./events";
import { Plant, STEP_S } from "./plant";

// ?backend=webgl (or webgpu) forces one graphics API.
const BACKENDS = ["auto", "webgpu", "webgl"] as const;
const backend = BACKENDS.find((b) => b === new URLSearchParams(location.search).get("backend"));

function App() {
  const twin = useRef<DigitalTwinElement>(null);
  const [speed, setSpeed] = useState(60);
  const [running, setRunning] = useState(true);
  const [part, setPart] = useState(0);
  const [events, setEvents] = useState<TwinEvent[]>([]);
  const line = useMemo(
    () => ({ "plant/line/speed": running ? speed : 0, "plant/line/running": running }),
    [speed, running],
  );

  // Motor temperatures come from the simulated plant, written through the element ref.
  useEffect(() => {
    let timer = 0;
    const el = twin.current;
    void el?.parts().then((parts) => {
      const plant = new Plant(parts.motor ?? 0);
      timer = window.setInterval(
        () => el.write(plant.step(STEP_S, line["plant/line/speed"])),
        STEP_S * 1000,
      );
    });
    return () => window.clearInterval(timer);
  }, [line]);

  const onEvent = (e: TwinEvent) => {
    if (NOISY.has(e.type)) return;
    setEvents((list) => [e, ...list].slice(0, LOG_SIZE));
  };

  return (
    <>
      <DigitalTwin
        ref={twin}
        scene="/scenes/factory.bin"
        view="closeup"
        backend={backend}
        document={doc}
        signals={line}
        onEvent={onEvent}
      />
      <aside>
        <label className="setting">
          Line speed
          <input
            id="speed"
            type="range"
            min={0}
            max={120}
            value={speed}
            onChange={(e) => setSpeed(Number(e.target.value))}
          />
        </label>
        <label className="setting">
          Running
          <input
            id="running"
            type="checkbox"
            checked={running}
            onChange={(e) => setRunning(e.target.checked)}
          />
        </label>
        <label className="setting">
          Part
          <span>
            <input
              id="part"
              type="number"
              min={0}
              value={part}
              onChange={(e) => setPart(Number(e.target.value))}
            />{" "}
            <button
              id="select"
              type="button"
              onClick={() => {
                void twin.current?.focusPart(part);
                void twin.current?.select(part);
              }}
            >
              Select
            </button>
          </span>
        </label>
        <ol id="events" reversed>
          {events.map((e) => (
            <li key={e.id} data-type={e.type}>
              {describe(e)}
            </li>
          ))}
        </ol>
      </aside>
    </>
  );
}

createRoot(document.getElementById("root")!).render(<App />);
