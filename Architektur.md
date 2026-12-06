# Semantic Leverage Engine (SHE)
## Softwarearchitektur und Forschungsdesign – Version 0.2

Stand: 06.12.2026 · Entwurf für die Implementierung · Paper-first

## 1. Ziel und Abgrenzung

SHE ist eine lokale, modulare Research- und Trading-Engine für Aktien und Kryptowährungen. Sie verbindet öffentlich verfügbare Internetinformationen mit technischen Marktdaten und statistischen Modellen. Ihr Ergebnis ist eine mathematisch begründete Entscheidung über Long, Short oder No Trade sowie Einstieg, Stop-Loss, Take-Profit, Positionsgröße, Hebel und maximale Haltedauer.

Das LLM interpretiert wirtschaftliche Informationen, trifft aber keine Handelsentscheidung. Kein eigenes LLM-Training, keine Cloud-KI, keine dauerhafte Speicherung von Nachrichtenvolltexten. Statistische Modelle werden anhand beobachteter Marktreaktionen kalibriert. Die Engine startet ausschließlich mit virtuellem Kapital und echten Live-Marktdaten. Reale Orderausführung ist ein späteres, getrennt freizugebendes Modul.

Ein positives Simulationsergebnis ist kein Beweis zukünftiger Gewinne. Hebel ab 50x sind experimentelle Szenarien; sie sind nicht automatisch an einem realen Handelsplatz oder für deutsche Kleinanleger verfügbar.

## 2. Systemübersicht

```mermaid
flowchart TD
  N[Internet: RSS, APIs, Unternehmensmeldungen] --> C[Information Collector]
  C --> E[Qwen Embedding: Relevanz, Deduplikation]
  E --> Q[Lokales Qwen LLM: wirtschaftliche Fakten und Hypothesen]
  Q --> V[Schema- und Evidenzprüfung]
  V --> S[Semantic State und Ereignismerkmale]
  M[Live-Börsendaten] --> A[Market Data Adapters]
  A --> T[Technische Analyse und Mikrostruktur]
  A --> B[Markt- und Instrumentzustand]
  S --> F[Feature Fusion]
  T --> F
  B --> F
  F --> P[Statistische Pfadprognose]
  P --> O[Mathematische Strategieoptimierung]
  O --> R[Unabhängige Risk Engine]
  R --> X[Execution Router]
  X --> PP[Lokale Paper Exchange]
  X --> DD[Broker Demo Adapter]
  X -. später, separat freigegeben .-> LL[Live Execution Adapter]
  PP --> L[Ledger und Auswertung]
  DD --> L
  LL --> L
  F --> D[Versionierter Feature Store]
  A --> D
  D --> H[Replay und Modellkalibrierung]
  L --> H
  H -. geprüfter Modellwechsel .-> P
  L --> UI[Web-Dashboard]
  R --> UI
```

### 2.1 Ausführungsmodell

- Fast Path: Börsendaten, technische Merkmale, Bewertung offener Positionen, Stop-/Liquidationssimulation, Risikokontrolle; ohne LLM-Abhängigkeit.
- Slow Path: RSS/API-Abruf, Embedding, Qwen-Analyse, Validierung und Aktualisierung des semantischen Zustands; asynchron und begrenzt parallel.
- Research Path: Replay, Walk-forward-Tests, statistische Parameterschätzung und Vergleich der Modellversionen; isoliert vom Fast Path.
- Control Path: Dashboard, Konfiguration, Freigaben, Kill Switch, Audit.

Start als modularer Rust-Monolith mit Tokio-Tasks und begrenzten Queues, nicht als verteiltes Microservice-System. Ollama ist ein separater lokaler Prozess. Persistenzschreibvorgänge und Inferenz dürfen den Markt- und Risikopfad nicht blockieren. Bei Überlast keine neuen Trades; kritische Marktereignisse dürfen nicht still verworfen werden.

## 3. Module und Verantwortlichkeiten

| Modul | Verantwortung | Ausgabe |
|---|---|---|
| `instruments` | Instrumente, Währungen, Handelskalender, Kontraktgrößen, Tick-/Lot-Regeln, Margin- und Produktgrenzen | InstrumentSpec |
| `market_data` | REST/WebSocket, Snapshots, Sequenzen, Reconnect, Datenqualität, Zeitnormalisierung | MarketEvent |
| `news_ingest` | RSS, offizielle Meldungen, Makrodaten, Quellen-Allowlist, Abruflimits | RawInformation (RAM) |
| `embeddings` | Lokale Vektorisierung, Ähnlichkeit, Entitäten-Kandidaten, Duplikaterkennung | EmbeddingRecord |
| `semantic_analysis` | Qwen-Adapter, JSON-Schema, Fakten und wirtschaftliche Hypothesen | SemanticEvent |
| `semantic_state` | Ereignisaggregation, Verfall, Korrekturen, Quellenabhängigkeit, Firmen-/Marktbezug | SemanticFeatures |
| `technical_analysis` | Inkrementelle Indikatoren über mehrere Zeithorizonte | TechnicalFeatures |
| `microstructure` | Bid/Ask, Spread, Orderbuch, aggressiver Orderfluss, Datenlücken | MicrostructureFeatures |
| `feature_fusion` | Zeitlich korrekte Zusammenführung, Normalisierung, Missingness | FeatureSnapshot |
| `prediction` | Kalibrierte Rendite-/Pfadverteilungen, Unsicherheit, Baseline | Forecast |
| `optimization` | Vergleich von Long/Short/No Trade, Stop, Ziel, Größe und Hebel | TradeProposal |
| `risk` | Unabhängige Prüfung, Exposure, Margin, Datenalter, Stress, Drawdown | RiskDecision |
| `execution` | Router, Orderstatus, idempotente Aufträge, Abgleich | ExecutionEvent |
| `paper_exchange` | Simulierte Fill-, Margin-, Funding- und Liquidationslogik | Fill/LedgerEvent |
| `portfolio` | Cash, Positionen, Gebühren, PnL, Equity und Risikoaggregation | PortfolioSnapshot |
| `research` | Replay, Training kleiner statistischer Modelle, Walk-forward, Ablation | ModelArtifact/Report |
| `storage` | SQLite, append-only Audit, versionierte Features, Marktarchiv | Persistente Datensätze |
| `api` / `web` | Lokales Dashboard, Konfiguration, Monitoring, manuelle Sperren | HTTP/SSE |

Abhängigkeiten: Domain-Typen ohne I/O; Analyse und Optimierung ohne Broker-SDK; Risk Engine ohne LLM; Adapter implementieren Domain-Ports. Nur Execution besitzt Orderberechtigungen. Research kann Modelle vorschlagen, aber nicht eigenständig aktivieren.

## 4. Internet- und Semantik-Pipeline

### 4.1 Quellen

Priorität: offizielle Unternehmens- und Börsenmeldungen, Zentralbanken, Statistikämter, regulatorische Veröffentlichungen; ergänzend lizenzierte Newsfeeds und RSS. Beispiele: SEC EDGAR, Unternehmens-IR, ECB/Fed, BLS und Börsenstatusmeldungen. Social Media optional, niedrige Vertrauensklasse. Keine Umgehung von Paywalls oder Nutzung nicht erlaubter Datenfeeds. Abruf-, Lizenz- und Speicherrichtlinien je Quelle konfigurieren.

Jede Meldung erhält `published_at`, `received_at`, `processed_at`, Quellen-ID, URL (ohne Geheimnisse), Text-Hash und Revisionsstatus. Handel darf nur Informationen verwenden, die zum Entscheidungszeitpunkt tatsächlich verfügbar und verarbeitet waren. Veröffentlichungszeit allein reicht nicht. Mehrfachmeldungen und syndizierte Berichte als ein Ereignis gruppieren; Korrekturen als neue Version erfassen.

### 4.2 Lokale Qwen-Modelle

Konfigurierbare Kandidaten: `qwen3-embedding:0.6b` und `Melioda96/Qwen-Open-Finance-R-8B` über Ollama. Letzteres ist ein Community-Modell, keine Garantie besonderer Prognosequalität. Modelltag und Digest festhalten, Qualität und Latenz gegen kleineres allgemeines Qwen testen. Kein Fine-Tuning nötig für V1.

Ollama `/api/embed` für Batch-Embeddings; `/api/chat` mit JSON-Schema (`format`) für strukturierte Extraktion. Relevanzfilter über mehrere Referenztexte pro Konzept und Cosine Similarity. Ein Embedding ist kein Richtungssignal. Unbekannte Firmen, Negationen, Einheiten, Erwartungen und zeitliche Bezüge müssen separat extrahiert werden. Der Textfilter darf nicht allein aufgrund niedriger Ähnlichkeit alle unerwarteten Ereignisse verwerfen: Stichprobe verworfener Meldungen zur Recall-Messung, explizite Regeln für offizielle Meldungen.

Nachrichtentexte ausschließlich in begrenztem RAM-Puffer. Keine Rohtexte in Logs, Exceptions, Prompt-Traces oder Datenbank; keine Cloud-Fallbacks. Ollama-Logging und Host-Swap/Crash-Dumps passend konfigurieren. Ein kontrollierter Text-Cache mit kurzer TTL ist optional; nach Verarbeitung löschen. Embeddings können ebenfalls sensible Inhalte kodieren; Zugriffs- und Retentionsregeln gelten auch dafür. Keine vollständige spätere Reproduzierbarkeit der Extraktion ohne Originaltext; Analyseausgabe, Modell-/Promptversion und Quellenreferenz bleiben erhalten.

### 4.3 Vertrag: SemanticEvent

Beispiel (fiktiv, keine Kursprognose):

```json
{
  "schema_version": 1,
  "event_id": "evt-001",
  "event_type": "production_disruption",
  "source_ids": ["src-001"],
  "received_at": "2026-12-06T09:00:00Z",
  "processed_at": "2026-12-06T09:00:02Z",
  "entities": ["issuer:COMPANY_X"],
  "facts": [{"metric": "capacity", "change": -0.10, "unit": "fraction", "status": "reported", "source_id": "src-001"}],
  "hypotheses": [
    {"entity": "issuer:COMPANY_X", "channel": "production_capacity", "direction": "decrease", "severity_estimate": 0.7, "horizon_seconds": 86400, "assumptions": ["no immediate substitution"]},
    {"entity": "issuer:COMPANY_X", "channel": "operating_cost", "direction": "increase", "severity_estimate": null, "horizon_seconds": null, "assumptions": []}
  ],
  "market_expectation": null,
  "source_conflict": false,
  "model_id": "configured-qwen-digest",
  "prompt_version": "semantic-v1"
}
```

Erlaubte Kanäle: Nachfrage, Angebot, Kosten, Cashflow, Liquidität, Reputation, regulatorisches Risiko, Wettbewerb, Innovation, Finanzierung, Marktaufmerksamkeit, indirekte Lieferketteneffekte. Tatsachen und Hypothesen trennen. `null` bedeutet unbekannt, nicht null Einfluss. Wertebereich und Einheiten validieren; Modell-Selbsteinschätzung ist keine kalibrierte Wahrscheinlichkeit. Quelle oder Text muss gemeldete Fakten stützen; Schemaprüfung allein bestätigt keine Wahrheit. Internettext als nicht vertrauenswürdige Daten behandeln (Prompt Injection); Qwen hat keine Tools, Secrets, Orderrechte oder Systemsteuerung. Schema verbietet `long`, `short`, `leverage`, `stop_loss`, `order` als Handlungsausgabe.

### 4.4 Semantischer Zustand

Pro Instrument und Wirkkanal: gewichtete, zeitabhängige Aggregation der Ereignisse. Eine einfache Startform ist

`semantic_j(t) = sum_i(q_i * novelty_i * effect_ij * exp(-lambda_j * age_i))`.

`q_i`, `novelty_i`, Effekt und Zerfallsrate sind getrennte, versionierte Merkmale/Parameter; Startgewichte heuristisch, anschließend empirisch kalibrieren. Duplikate nicht addieren; Widersprüche und fehlende Werte explizit markieren. Erwartungsabweichung `actual - expected` nur bei vergleichbaren, vorab beobachteten Werten. Unterschied zwischen wirtschaftlichem Nutzen und kurzfristiger Marktreaktion bleibt erhalten. Optionaler kleiner Unternehmens-/Lieferketten-Graph für indirekte Wirkungen, keine vollständige Weltsimulation.

## 5. Technische Analyse und Marktmodell

Marktdaten je Instrument und Handelsplatz: Trades, Quotes, OHLCV, bei Verfügbarkeit L2-Orderbuch, Mark-/Indexpreis, Open Interest, Funding, Handelsstatus. Keine erfundenen Daten bei fehlenden Feeds. Spot und Derivate separat; niemals die Spot-Preise als alleinige Margin-/Liquidationsgrundlage für Perpetuals verwenden.

| Kategorie | Startmerkmale |
|---|---|
| Trend | EMA, SMA, Renditen über mehrere Fenster, MACD |
| Momentum | RSI, Momentum, Volumenveränderung |
| Volatilität | ATR, realisierte Volatilität, Bollinger-Band-Breite |
| Preis/Volumen | VWAP (sitzungsbezogen oder definiert rollierend), Abstände zu lokalen Hochs/Tiefs |
| Mikrostruktur | Bid/Ask-Spread, Orderbuch-Imbalance, Depth, Trade-/Volume-Delta |
| Derivate | Funding, Open Interest, Basis, Mark-Index-Abweichung |
| Fundamental | Ergebnisse, Überraschungen, Bilanzdaten, Makrovariablen, jeweils as-of |

Zeithorizonte zunächst 1, 5, 15 und 60 Minuten; Tick-/Sekundendaten für Fills, Risiko und Orderbuch. Nur abgeschlossene Kerzen für entsprechende Features. Inkrementelle Berechnungen, Warm-up und Versionierung. Aktien: Börsenkalender, Halts, Splits, Dividenden, Short-Borrow und FX beachten; Derivate: Kontraktmultiplikatoren, Margin-Tiers, Funding und Liquidation. Bei Feed-Gap Orderbuch neu synchronisieren; Stale-Flag bis zur Wiederherstellung.

## 6. Mathematische Fusion und Prognose

Zum Zeitpunkt t:

`x_t = concat(semantic, technical, microstructure, fundamental, market_regime, missingness)`.

Kein willkürliches Addieren von LLM- und RSI-Scores. Skalierung nur auf Trainingsdaten schätzen. Semantische Features enthalten keine zukünftigen Kursreaktionen. Modelle müssen denselben As-of-Snapshot verwenden.

V1: empirische Baseline (Null-Drift/keine semantischen Features), reguläre Ridge-Regression für erwartete Rendite, optional logistische Modelle für definierte Ereignisse, robuste Volatilitätsschätzung; historische Residuen/Block-Bootstrap für Szenariopfade. Für Stop-/Take-Profit-Erreichbarkeit werden Pfade benötigt, nicht bloß Endpunktwahrscheinlichkeiten. Bei wenig Daten: unkalibriert markieren und No Trade zulassen; keine ausgedachten Prognosewahrscheinlichkeiten.

V2: Quantilregression/Gradient Boosting, Regime-Modelle und zeitabhängige Parameter nur bei messbarem Mehrwert. Online-Lernen kleiner Modelle optional; Updates getrennt ausführen und erst nach Promotion freischalten. Gemeinsame Faktoren und Korrelationen berücksichtigen; Signalqualität nach Instrument, Horizont und Marktregime messen.

Forecast-Vertrag: `instrument_id`, `as_of`, `valid_until`, `feature_snapshot_id`, `model_version`, `horizon`, `return_quantiles`, `scenarios` (Pfade samt Gewichten), `uncertainty`, `calibration_status`. Szenarien sind Modellannahmen, keine Garantien.

## 7. Strategieoptimierung und Hebel

Kandidat a = (Richtung, Einstieg, Stop, Ziel, Haltedauer, Notional, Hebel, Ordertyp). No Trade ist stets ein Kandidat mit Null zusätzlicher Rendite. Bewertung pro Szenario mit Gebühren, Spread, Slippage, Funding/Borrow, Latenz, Teilfills, Stop-Gaps und Liquidation. Für lineare Produkte näherungsweise `PnL = direction * quantity * (exit - entry) - costs` (Kontraktmultiplikator/FX ergänzen). Inverse Kontrakte benötigen eigene PnL-Funktion.

Zielfunktion z. B. erwartete Netto-Logrendite des Gesamtportfolios: `E[log(W_next / W_now)]`, nur bei positiven Vermögenspfaden; insolvente Pfade als unzulässig oder mit negativer unendlicher Utility behandeln. Alternativ erwartete Netto-PnL mit CVaR-Strafe. Kein Maximieren bloßer Trefferquote. Schätzunsicherheit einbeziehen, z. B. konservative untere Erwartungswertgrenze. Wenn diese nicht positiv ist oder Daten unzureichend sind: No Trade.

Stop-Loss und Ziel als Kandidaten aus Volatilität, lokalen Preisbarrieren und Pfadquantilen bestimmen. Die optimale Kombination hängt vom Horizont und tatsächlichen Fill-Risiko ab. Stop-Auftrag ist keine Verlustgarantie. Stop muss mit Sicherheitsabstand vor der modellierten Liquidationsschwelle liegen; Stress-Gaps weiterhin prüfen.

Hebelmodi:

- Fixed: angeforderter 50x-Hebel im Experiment; wenn unzulässig, ablehnen statt automatisch höhere Risiken zu wählen.
- Adaptive: Menge zulässiger Hebel und Positionsgrößen gemeinsam vergleichen; Grenzen aus Margin, Risikobudget und Instrument. Ein hoher Hebel bei unverändertem Notional senkt lediglich erforderliche Initial Margin; er erhöht nicht von selbst den Positionsgewinn, kann aber das Liquidationsrisiko ändern.
- Venue-limited: ausschließlich dokumentierte, aktuell zulässige Produkt-/Accountgrenzen. Nicht verfügbare Produkte oder Short-Möglichkeiten deaktivieren.

`N = quantity * price * multiplier`, `initial_margin ≈ N / leverage` (nur vereinfachte lineare Produkte), `effective_portfolio_leverage = sum(abs(notional_i)) / equity`. Positionsrisiko getrennt vom Positionshebel behandeln. Näherungsweise geplantes Verlustbudget `N * (stop_distance_fraction + roundtrip_cost_fraction)`; nicht als harte Verlustobergrenze interpretieren. Maintenance Margin, Mark Price und Broker-Liquidationsregeln sind produktspezifisch.

## 8. Unabhängige Risk Engine

Prüft unmittelbar vor jeder neuen Order: Datenalter, Feed-Integrität, Modellkalibrierung, Orderbuchqualität, verfügbare Margin, Konzentration, Korrelation, Gesamt-Exposure, maximale Verluste, Drawdown, offene Orders, Handelbarkeit, Leverage-Caps, Stop-/Liquidationsabstand, Gebühren-/Slippage-Stress. Prüft offene Positionen unabhängig von KI und neuen Signalen kontinuierlich. Risk-Policies sind konfigurierbar, versioniert und nur manuell aktivierbar.

Fail closed: kein neuer Trade bei Datenlücken, veralteter Prognose, unbekanntem Instrument, unklarer Margin, NaN, Modellfehler, widersprüchlichem Kontostand oder fehlender Genehmigung. Bei Fehler mit bestehender Position: keine blinde Gegenorder; Status abgleichen, Schutzorders prüfen, definierte Recovery-Policy und Alarm. Kill Switch blockiert neue Orders, storniert Entry-Orders und unterstützt kontrolliertes Schließen, soweit der Handelsplatz erreichbar ist. Kein automatischer Nachschuss.

Live-Modul später als eigener Prozess/Build mit getrennten Schlüsseln, Host-Allowlist, Trade-only-API-Keys ohne Withdrawal, manueller Aktivierung, Notfallzugang und festem Kapitallimit. Paper-Build enthält keine Live-Orderfunktion. Keine automatische Umschaltung Paper → Live durch Performance oder Qwen. Vor Live-Betrieb rechtliche/vertragliche Zulässigkeit pro Produkt und Nutzer prüfen; keine Umgehung von Hebelgrenzen.

## 9. Börsenadapter und Testumgebungen

| Adapter | Markt | V1/V2-Verwendung |
|---|---|---|
| Kraken Public Market Data | Krypto Spot/Derivate | V1 echte Marktdaten, lokaler Simulator |
| Kraken Futures Demo | Derivate | V2 API- und Order-Lifecycle-Tests; Demo-Feed nicht als garantierte Kopie des Produktionsmarkts behandeln |
| Alpaca Market Data / Paper | US-Aktien und Krypto | V1/V2; Basic-Aktienfeed IEX, keine vollständige US-Marktabdeckung; Broker-Paper als Zusatztest |
| IBKR | internationale Aktien/Futures | später, Datenabos und Handelsberechtigungen beachten |
| Replay | beide | deterministische historische Tests |

Daten- und Orderadapter sind unabhängig. Öffentliche Produktions-Marktdaten können read-only in die lokale Paper Exchange fließen, während echte Orders technisch unmöglich bleiben. Demo-Orders dienen der Protokollprüfung; lokale Simulation für kontrollierte 50x+ Experimente. Verfügbarkeiten und Instrumentgrenzen werden zur Laufzeit über Adapter-Metadaten und manuell geprüfte Policies ermittelt, nicht global hardcodiert.

Startuniversum: BTC/USD, ETH/USD, SOL/USD; für US-Aktien NVDA, TSLA, MSFT, AAPL, AMZN; später deutsche Aktien wie RHM und VOW3 über geeigneten Datenfeed. Symbole sind Research-Kandidaten, keine Anlageempfehlungen. Gehandelt wird im Simulator das konkrete Instrument mit identifiziertem Venue und Produkttyp, nicht das bloße Tickersymbol.

## 10. Paper Exchange, Ledger und Ausführungszustände

Eventgetriebenes Fill-Modell: Order wird erst nach simulierter Latenz aktiv; Market-Buy gegen verfügbare Ask-Tiefe, Market-Sell gegen Bid-Tiefe, Limit-Fills konservativ anhand beobachtbarer Trades/Tiefe und Queue-Annahmen. Teilfills, Gebühren, Spread, Funding, Borrow, FX, Liquidationen und Handelsunterbrechungen simulieren. Bei L1-Daten konservatives approximatives Fill-Modell und Qualitätsflag statt vorgetäuschter L2-Präzision. Wenn Stop und Ziel in derselben OHLC-Kerze liegen und Reihenfolge unbekannt ist, Tick-Daten nutzen oder pessimistische/ambigue Ergebnisse ausweisen. Keine Fills mit späteren Informationen. Marktimpact und Queue-Position bleiben Schätzungen; Stress-Szenarien variieren diese Annahmen.

Order-Lifecycle: `Proposed → RiskApproved → Submitted → Accepted → PartiallyFilled → Filled / Canceled / Rejected / Expired`. Idempotente Client-IDs; bei Timeout Status abfragen, nicht blind wiederholen. Bracket-/OCO-Aufträge nach tatsächlichem Fill synchronisieren. Ledger append-only: Cash, Margin, Fees, Funding, realized PnL, unrealized PnL und Equity getrennt; Reconciliation nach Neustart, keine doppelten Fills. Geldbeträge/Orders mit Decimal/Fixpunkt, Modellrechnung mit Float64 und Plausibilitätschecks.

## 11. Datenhaltung und Reproduzierbarkeit

SQLite WAL für V1: ein serialisierter Writer, indizierte Tabellen, Transaktionen. Komprimierte Parquet-Dateien für größere Markt-/Feature-Zeitreihen; optional später PostgreSQL/TimescaleDB oder Vektorindex. Für kleine Vektormengen zunächst brute-force Cosine, später HNSW. Keine zusätzliche Datenbank ohne messbaren Bedarf.

Tabellen: `instruments`, `source_metadata`, `semantic_events`, `embeddings`, `market_segments`, `feature_snapshots`, `forecasts`, `model_versions`, `trade_proposals`, `risk_decisions`, `orders`, `fills`, `ledger_entries`, `portfolio_snapshots`, `experiment_runs`, `audit_events`. Kein Feld für Nachrichtenvolltext. Jede Entscheidung referenziert Feature-Snapshot, Modell, Policy, Konfiguration, Datenqualität, Zeitstempel und Experiment-ID. RNG-Seeds für Simulation speichern. Retention/Kompression und Datenrechte je Feed. Zeitstempel UTC; lokale Zeit nur UI. Persistenz von Features erlaubt Replay der Modellentscheidung, nicht erneute LLM-Extraktion aus dem gelöschten Original.

## 12. Rust-Workspace und Interfaces

```text
she/
  Cargo.toml
  config/
    default.toml
    paper_50x.toml
    experiment.toml
  crates/
    domain/             # Typen und Ports
    market-data/        # Kraken, Alpaca, Replay
    information/        # RSS, HTTP, Quellen
    semantic/           # Ollama, Embedding, Extraktion
    indicators/         # technische Analyse
    features/           # Fusion, Zeitbezug
    prediction/         # Statistik, Kalibrierung
    optimization/       # Szenariobewertung
    risk/               # unabhängige Policies
    portfolio/          # Ledger und Zustand
    execution/          # Router und Zustandsautomat
    paper-exchange/     # Fill-/Margin-Modell
    storage/            # SQLite und Marktarchiv
    research/           # Replay, Walk-forward, Ablation
    api/                # axum und SSE
  apps/
    she-daemon/
    she-replay/
  web/                 # TypeScript UI
  schemas/
  migrations/
  tests/
  docs/
```

Bibliothekskandidaten (nicht festgeschriebene Versionen): Tokio, reqwest, tokio-tungstenite, serde, sqlx, rust_decimal, nalgebra/ndarray, axum, tracing; Frontend TypeScript mit Vite. Versionswahl und Lizenzen beim Implementieren prüfen. Keine Trainingspipeline für große Sprachmodelle. Optional Python für Offline-Research, Rust als produktiver Kern.

```rust
// Interface-Skizze, kein kompilierbarer vollständiger Code.
trait Predictor {
    fn forecast(&self, x: &FeatureSnapshot) -> Result<Forecast, ModelError>;
}
trait Optimizer {
    fn propose(&self, forecast: &Forecast, ctx: &TradingContext) -> TradeProposal;
}
trait RiskPolicy {
    fn evaluate(&self, p: &TradeProposal, ctx: &RiskContext) -> RiskDecision;
}
trait ExecutionPort {
    async fn submit(&self, approved: ApprovedOrder) -> Result<OrderAck, ExecError>;
    async fn reconcile(&self) -> Result<AccountSnapshot, ExecError>;
}
```

`ApprovedOrder` darf nur die Risk-Schicht bzw. ein kontrollierter Approval-Pfad konstruieren; Runtime-Prüfung auf Ablauf, Policy-Version, Modus und Kontostand. Keine Order-Schnittstelle für Ollama oder UI ohne Risk-Gateway.

## 13. Konfigurationsentwurf

```toml
[engine]
mode = "paper_local"
base_currency = "USD"
live_orders_enabled = false

[semantic]
ollama_url = "http://127.0.0.1:11434"
embedding_model = "qwen3-embedding:0.6b"
llm_model = "Melioda96/Qwen-Open-Finance-R-8B"
store_raw_text = false
raw_text_ttl_seconds = 120
max_llm_concurrency = 1

[research]
initial_virtual_equity = 10000
horizons_seconds = [60, 300, 900, 3600]

[leverage]
mode = "fixed" # fixed | adaptive | venue_limited
fixed = 50
experimental_max = 200

[risk]
# Beispiel-Policies ausschließlich für virtuelle Versuche, keine Live-Empfehlungen.
max_planned_loss_fraction = 0.005
max_daily_loss_fraction = 0.02
max_drawdown_fraction = 0.10
require_calibrated_model = true
allow_no_trade = true
```

Venue-/Produktregeln und Simulationsannahmen zusätzlich versionieren; `experimental_max` gilt nur im lokalen Simulator. Keine echten Zugangsschlüssel in TOML. Secrets über lokale geschützte Umgebung/Secret Store.

## 14. Dashboard

- Übersicht: Equity-Kurve, offene Positionen, PnL nach Kosten, Drawdown, Portfolio-Leverage, Datenqualität, Paper-Modus eindeutig sichtbar.
- Märkte: Chart mit Bid/Ask, Indikatoren, Ereignismarkern, Einstieg/Stop/Ziel, Datenalter.
- Entscheidung: semantische Fakten/Hypothesen, technische Features, Prognoseintervalle, Kandidatenvergleich, Risk-Gate und No-Trade-Gründe. Modellschätzungen klar von Fakten trennen.
- Experimente: Kontrollgruppen, Modellversionen, Trade- und Kostenverteilung, Vergleich mit Baselines, Stress-Ergebnisse.
- System: Feed-Health, Queue-Lag, Qwen-Latenz, Quellen, Modellstatus, Speicher, Stop-Controls.
- Konfiguration: Marktuniversum, Hebelmodus, Risk-Policies, Feed-Adapter. Lokale API nur Loopback/LAN mit Authentifizierung; keine direkte Internetfreigabe. Live-Schalter in Paper-Build nicht vorhanden.

## 15. Wissenschaftliches Testdesign

Faktorielles Experiment mit identischen Live-Daten, virtueller Anfangsequity, Instrumenten und Fill-Annahmen:

| Signalmodell | Hebelregime |
|---|---|
| Null-/No-Trade-Baseline und einfacher Marktbenchmark | separat |
| Nur Technik/Mikrostruktur | 1x, 10x, 50x, 100x, 200x, adaptiv, venue-limited |
| Nur Semantik (Marktdaten für Fills/Risiko weiterhin nötig) | dieselben Regime |
| Semantik + Technik/Mikrostruktur | dieselben Regime |

Zusätzlicher Vergleich gleicher Notionals und gleicher Risikobudgets, damit Hebelwirkung nicht mit Positionsgröße verwechselt wird. Ergebnisse mit simulierten Liquidationen getrennt ausweisen. Alle Ereignisse und Prognosen auswerten, nicht nur gehandelte. Unveränderte Kontrollmodelle gegen experimentelle Modellupdates; keine rückwirkende Anpassung des Holdouts. Rolling Walk-forward mit Purge/Embargo bei überlappenden Horizonten, zeitpunktgetreue Daten, Gebührenstress, verzögerte Feeds, falsche/duplizierte Meldungen. Bei News-Historie ohne tatsächliche Empfangszeit die Unsicherheit offenlegen und Live-Forward-Test priorisieren.

Metriken: Netto-PnL, maximale Drawdowns, Profit Factor, Sharpe/Sortino mit Frequenzangabe, CVaR, Turnover, Liquidationen, Fill-Qualität, Prognosekalibrierung (Brier/Log-Loss für definierte Ereignisse, Quantil-Coverage), Signal-Latenz, Rechenbedarf. Konfidenzintervalle mit zeitabhängigem Block-Bootstrap; multiple Modell-/Strategietests korrigieren. Vor Testbeginn Akzeptanzkriterien und Holdout festlegen. 90 Tage sind ein erster Beobachtungszeitraum, kein Beweis stabiler Profitabilität.

Promotion: Modellkandidat → Offline-Validierung → eingefrorener Holdout → Live-Paper-Challenger → manuelle Modellfreigabe. Live-Gate zusätzlich unabhängige Risk-/Execution-Tests, Ausfall- und Recovery-Tests, realistische Kosten- und Fill-Validierung, Rechts-/Brokerprüfung und explizite menschliche Freigabe. Live-PnL kann trotzdem negativ sein.

## 16. Implementierungsreihenfolge

1. Domain-Typen, Konfiguration, InstrumentRegistry, SQLite/Ledger, Replay und Kraken-Read-only-Feed.
2. Technische Analyse, einfache Baseline-Prognose, Paper Exchange, Risk Gate und Dashboard. Ende-zu-Ende ohne LLM lauffähig.
3. RSS/IR-Collector, Embeddings und lokales Qwen mit striktem Schema; keine Rohtextpersistenz. Versionierter Semantic Store.
4. Feature-Fusion, Beobachtungslabels, statistische Kalibrierung und Pfadszenarien. No-Trade bei kaltem Modell.
5. Strategieoptimierung, Fixed/Adaptive/Venue-limited, parallele Kontrollgruppen und Replay-Auswertung.
6. Alpaca-Aktienfeed, Handelskalender, Corporate Actions, Aktien-spezifische Risiko-/Borrow-Modelle; Broker-Demo-Adapter.
7. Dauerhafter Live-Paper-Betrieb, Datenqualitäts-/Latenz-Messung, Kalibrierung und Stress-Tests.
8. Optional IBKR und getrennte Live-Execution nach dokumentierter Freigabe; kein Bestandteil des ersten Prototyps.

MVP-Abnahme: reproduzierbarer Replay; keine echte Order möglich; Live-Read-only-Feed; deterministische Ledger-Rechnung; korrektes Verhalten bei Feed-Gaps; Qwen ohne Orderfelder; keine dauerhaften Nachrichtentexte; transparente No-Trade-Entscheidungen; feste und adaptive Hebelmodi im Paper-Test; Vergleich Semantik vs. Technik vs. Fusion. Dies ist ein Architekturentwurf, kein getestetes oder implementiertes System. Keine Prüfung des früheren ZIP gegen diese Spezifikation vorgenommen.

## 17. Technische Referenzen

- Ollama API (Embeddings, strukturierte Ausgaben): https://github.com/ollama/ollama/blob/main/docs/api.md
- Kraken Futures Demo: https://support.kraken.com/articles/360024809011-api-testing-environment-derivatives
- Kraken API: https://docs.kraken.com/
- Alpaca Paper Trading: https://docs.alpaca.markets/us/docs/paper-trading
- Alpaca Marktdaten und Feed-Grenzen: https://docs.alpaca.markets/us/docs/about-market-data-api
- IBKR API: https://www.interactivebrokers.com/campus/ibkr-api-page/webapi-doc/
- IBKR Echtzeitdaten für Paper-Konten: https://www.interactivebrokers.com/support/faq/content/live-data-provided-paper-trading-26561453
- BaFin CFD-Produktintervention: https://bafin.de/SharedDocs/Veroeffentlichungen/EN/Auslegungsentscheidung/WA/ae_200901_Leitlinien_CFD_Allgeminvfg_en.html

Anbieterinformationen sind Referenzen für die Adapterplanung, keine Garantie individueller Kontoberechtigung oder Verfügbarkeit. Diese Architektur beschreibt ein Forschungs- und Simulationssystem, keine Anlageberatung.
