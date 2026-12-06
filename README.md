# Semantic Leverage Engine v0.3.0

Rust-Umgebung für drei vergleichbare Paper-Trading-Experimente auf öffentlichen Marktdaten. Alle Positionsgrößen und Ergebnisse beziehen sich auf virtuelles Kapital. Die Engine verwendet keine Börsenschlüssel oder Order-Endpunkte.

## Start

```bash
cargo run --release
```

Das Dashboard ist unter http://127.0.0.1:8091 erreichbar. `config.toml` enthält Markt, Zeitfenster, Kosten, Risikogrenzen und das gemeinsame Raster für Hebel, Stop und Take-Profit.

Für die zwei Varianten mit Nachrichtenkontext benötigt Ollama die konfigurierten lokalen Modelle.

```bash
ollama pull qwen2.5:7b
ollama pull qwen3-embedding:0.6b
ollama serve
```

Mit `[news]` und `enabled = false` läuft die technische Variante ohne Ollama. Die kombinierte Variante nutzt dann ihre technische Basis. Die semantische Variante wartet auf Wirtschaftsinformationen.

## Marktdaten und wirtschaftliche Merkmale

- Die Engine verarbeitet Best Bid und Ask, sichtbare Mengen sowie Mark Price und Funding aus getrennten WebSockets. Geschlossene 1-Minuten-Kerzen und Open Interest kommen über öffentliche REST-Endpunkte. [Binance-WebSocket-Routing](https://developers.binance.com/docs/derivatives/usds-margined-futures/websocket-market-streams/Important-WebSocket-Change-Notice) · [Binance-Marktdaten](https://developers.binance.com/en/docs/catalog/core-trading-derivatives-trading-usd-s-m-futures/api/rest-api/market-data)
- Die geschlossenen Kerzen liefern EMA, SMA, RSI, MACD, ATR, Bollinger-Bänder, VWAP, Support und Resistance sowie Volumen-Delta und historische Volatilität. VWAP verwendet Quote-Volumen geteilt durch Basisvolumen über 20 Kerzen. Das Volumen-Delta stammt aus dem Taker-Kaufvolumen der Kerzen. Offene Kerzen bleiben außen vor.
- Qwen-Embeddings vergleichen RSS-Auszüge mit konfigurierbaren Themen. Nahe Duplikate werden per Kosinusähnlichkeit aussortiert. Für relevante Artikel extrahiert Qwen ein typisiertes Ereignis mit betroffener Entität, Schwere, Unsicherheit und geschätzter Dauer. Die wirtschaftlichen Kanäle umfassen Nachfrage, Produktionskapazität, Produktionskosten, Liquidität, Finanzierungskosten, verfügbares Angebot, Reputationsrisiko, regulatorisches Risiko, Markterwartung und Lieferkettendruck. [Ollama-Embeddings](https://docs.ollama.com/api/embed) · [Strukturierte Ausgaben in Ollama](https://docs.ollama.com/capabilities/structured-outputs)
- Der JSON-Vertrag lässt ausschließlich wirtschaftliche Felder zu. Relevanz und Neuheit kommen aus dem Embedding-Vergleich. Die Engine gewichtet beobachtete Effekte nach Alter, Relevanz, Neuheit, Schwere und Unsicherheit. Unbekannte Effekte bleiben als fehlende Werte erhalten.

Ollama und öffentliche REST-Abfragen laufen in eigenen Tasks. Die Engine verarbeitet frische Kurse und überwacht offene virtuelle Positionen bei Kursänderungen. Der Nachrichtenabruf akzeptiert bis zu 8 MB pro RSS-Antwort und hält Auszüge nur im RAM. Nach einem Modellfehler bleibt ein Artikel bis zum Gültigkeitsende in der begrenzten Warteschlange. Beim ersten erfolgreichen Abruf dient der bestehende Feed-Bestand als Ausgangspunkt. Das Auditlog speichert abgeleitete Ereignisse und Herkunft, einschließlich der extrahierten Entität, ohne den RSS-Titel oder Auszug als eigene Felder zu übernehmen. Ollama kann eigene Logs und Caches führen.

Die Standardkonfiguration ergänzt die Federal Reserve um die veröffentlichten RSS-Quellen der EZB, des U.S. Bureau of Labor Statistics und der SEC. Jeder Feedabruf hat ein eigenes Zeitlimit. [EZB-RSS](https://www.ecb.europa.eu/home/html/rss.pl.html) · [BLS-RSS](https://blsmon1.bls.gov/help/hlp_rss.htm) · [SEC-RSS](https://www.sec.gov/about/rss-feeds)

`[news.exposures.BTCUSDT]` definiert Namen und Aliasse für das Instrument, zugehörige Märkte und die Makroökonomie. Die Zuordnung vergleicht den vollständigen normalisierten Namen. Wirtschaftliche Kanäle aus diesen drei Bereichen werden getrennt aggregiert. Für die Makrogruppe gelten Geldpolitik, Fiskalpolitik, Makrodaten und Regulierung als zulässige Ereignistypen. Meldungen ohne zuordenbare Entität bleiben im Auditlog und erscheinen als außerhalb der konfigurierten Zuordnung. Ohne einen Abschnitt für das aktuelle Symbol qualifiziert sich nur der Symbolname selbst.

## Drei vergleichbare Varianten

| Variante | Eingang für die Prognose |
|---|---|
| Technical | Trend, historische Volatilität, Handelsfluss und Derivatedaten |
| Semantic | Wirtschaftliche Effekte aus relevanten Nachrichten |
| Combined | Technische Merkmale und wirtschaftliche Effekte. Bei fehlenden Nachrichten verwendet die Variante ihre technische Basis. |

Alle Varianten starten mit demselben virtuellen Guthaben und verwenden dasselbe Kandidatenraster, dieselben Kosten, dieselbe virtuelle Ausführung und dieselben Risikoregeln. Die Kontostände entwickeln sich unabhängig. Marktpreise und Orderbuchtiefe werden auch für die Ausführung der semantischen Variante benötigt.

Die statistische Suche vergleicht Merkmalsgruppen historischer Beobachtungen. Trend und Volatilität haben je einen Repräsentanten. RSI, SMA und weitere verwandte Indikatoren erscheinen zur Diagnose im Dashboard. Volumen-Delta und Orderbuch-Imbalance bilden eine Gruppe für den Handelsfluss. Funding und Open Interest teilen sich eine Gruppe für den Derivatmarkt. Dadurch führt die Anzeige korrelierter Indikatoren zu keiner mehrfachen Gewichtung.

## Kursverteilung und Optimierung

1. Die Engine speichert bei Beginn eines Beobachtungsfensters seine Merkmale und die vorhandenen Prognosen. Im Verlauf zeichnet sie vier Mid-Price-Punkte auf. Einen Pfad mit fehlenden Zeitpunkten verwirft sie. Für Technical und die technische Basis von Combined bleiben die letzten 512 abgeschlossenen Pfade verfügbar. Für die semantische Suche behält die Engine zusätzlich bis zu 4.096 unterschiedliche dominante Ereignis-IDs mit je einem abgeschlossenen Referenzpfad. Diese Sammlung bleibt über reguläre Checkpoints erhalten.
2. Für jede Variante bilden hinreichend ähnliche abgeschlossene Pfade eine empirische Verteilung. Jeder ausgewählte Pfad erhält die gleiche Masse. `/api/status` liefert die Pfade in Basispunkten, Quantile an allen vier Zeitpunkten, die Häufigkeit für fallende, unveränderte und steigende Endpreise sowie ein deskriptives Wilson-Intervall für die Aufwärtshäufigkeit.
3. Dieselben beobachteten Marktfenster liefern je Kandidat virtuelle Nettorenditen. Bid/Ask, Latenz, sichtbare Menge, Slippage, Gebühren, Funding und Liquidation gehen über dieselbe Ausführungssimulation ein. Die Optimierung wählt zwischen Long, Short und No Trade. Sie sucht unter den Handelsparametern den höchsten positiven konservativen Nettoertrag, begrenzt durch Kontostand, Risikobudget, Margin und Liquidität.
4. Eine Prognose zählt zur Auswertung, wenn sie vor dem beobachteten Kursfenster vorlag. Semantic und Combined mit Nachrichten lassen den aktuellen dominanten Ereignisschlüssel bei der Nachbarsuche außen vor. Mehrere Fenster mit demselben Schlüssel erzeugen gemeinsam höchstens einen semantischen Referenzpfad und einen gepaarten Vergleich. `min_samples` verlangt im semantischen Modell entsprechend viele unterschiedliche vergleichbare Ereignisse. Eine ID identifiziert einen Feed-Eintrag, dessen Inhalt die vorgelagerte Embedding-Deduplikation passiert hat. Verschiedene IDs können weiterhin korrelierte Ereignisse repräsentieren.

Der Kandidatenscore verwendet `notional * (Mittelwert − z × Standardfehler) / 10.000`. Das ist ein konservatives Auswahlkriterium für die Simulation. Autokorrelation, Regimewechsel und Mehrfachvergleiche begrenzen die Aussagekraft. Nach einem frischen Start stehen erst nach gesammelten vergleichbaren Kursfenstern Prognosen bereit. Ein anfänglicher Zeitraum mit No Trade ist vorgesehen.

### Intervallkalibrierung und Referenz

Für jeden der vier Prognosezeitpunkte misst die Engine den Abstand des beobachteten Werts zum vorab erzeugten Band. Pro Variante fließen die letzten bis zu 128 abgeschlossenen Prognosen in eine eigene Korrektur ein. Ab 20 beobachteten Fehlerwerten zeigt die Engine zusätzlich ein angepasstes 80-%-Zielintervall an. Die aktuell bewertete Beobachtung fließt erst nach der Bewertung in spätere Intervalle ein. Bei Marktregimewechseln kann sich die gemessene Abdeckung vom Zielwert unterscheiden. [Intervallkalibrierung](https://arxiv.org/abs/1905.03222)

Der Vergleich enthält eine Null-Drift-Referenz, die beobachtete Kurspfade mit ihren gespiegelten Pfaden kombiniert. Die Referenz eröffnet keine Positionen. Die gepaarte Intervallauswertung berücksichtigt ausschließlich gemeinsame Fenster mit angepassten Intervallen für alle drei Varianten und die Referenz. Sie zeigt die Abdeckung und den Intervallscore für Rohband und angepasstes Band auf denselben Fenstern. Der Intervallscore bewertet sowohl die Breite als auch die Größe verfehlter Grenzen. Niedrigere Werte sind besser. [Intervallscore](https://sites.stat.washington.edu/raftery/Research/PDF/Gneiting2007jasa.pdf#page=13)

## Kurse aufzeichnen und den Vergleich wiederholen

```bash
cargo run --release -- --record
# Nach dem Lauf mit Strg+C stoppen und SESSION durch den ausgegebenen Verzeichnisnamen ersetzen.
cargo run --release -- --replay runs/SESSION > vergleich.json
```

`--record` startet ein neues Experiment und schreibt `runs/SESSION/replay.jsonl`. Darin stehen Konfiguration, angenommene Markt- und Wirtschaftsereignisse, Verbindungsabbrüche und die Uhrzeit, zu der die Engine sie verarbeitet hat. Gespeichert werden die abgeleiteten Wirtschaftsereignisse. RSS-Auszüge und Embedding-Vektoren bleiben im RAM. Die Aufzeichnung wächst mit jedem verarbeiteten Ereignis.

`--replay` verwendet die gespeicherte Konfiguration und die ursprüngliche Reihenfolge. Die Wiedergabe läuft ohne Netzwerk, Ollama oder Dashboard-Server. `result.evaluation` enthält den gepaarten Prognosevergleich, `result.baseline_evaluation` die Null-Drift-Referenz und `result.portfolios` die virtuellen Konten zum Zeitpunkt des letzten aufgezeichneten Ereignisses. v0.3 kann v0.2-Aufzeichnungen neu auswerten. Die ursprüngliche Konfiguration bestimmt, welche Entitäten im Replay zuordenbar sind. Im Bericht stehen beide Versionsnummern. Der reguläre Stopp schreibt den Abschluss der Aufzeichnung. Ein fehlender Abschluss oder eine rückläufige Ereignisuhr führt zu einer Fehlermeldung.

## Neustart und Auswertung

Bei Stopp über Strg+C oder SIGTERM unter Unix speichert die Engine in `runs/SESSION/checkpoint.json` die offenen virtuellen Positionen, abgeschlossene Beobachtungen und die Vergleichsmetriken. Offene Einstiegsanfragen und unvollständige Kursfenster werden verworfen. Ein Absturz erzeugt keinen neuen Checkpoint.

```bash
cargo run --release -- --resume runs/SESSION
```

Eine Fortsetzung verwendet die gespeicherte Konfiguration und ein neues Auditlog mit Verweis auf den Ursprungslauf. Offene Positionen werden erst mit frischen Quotes weiterbewertet. Checkpoints aus v0.1 enthalten andere Portfolioarme und Kalibrierungsdaten. Sie können mit ihrer ursprünglichen Version fortgesetzt werden. Für v0.2 beginnt ein neues Experiment.

Bei einer Fortsetzung eines v0.2-Checkpoints bleiben Portfolios, technische Beobachtungen und die technische Gesamtauswertung erhalten. Die Ereignishistorie, die semantischen und kombinierten Bewertungsreihen sowie die gepaarte Auswertung beginnen mit der neuen Zuordnung neu. Für die neuen Standardquellen und Instrument-Aliasse ist ein neuer Lauf mit der aktualisierten `config.toml` vorgesehen.

Die Simulation verwendet die oberste Orderbuchstufe und vereinfachte Margin-, Funding- und Liquidationsregeln. Für Kurs- und Funding-Ereignisse während eines Ausfalls stehen keine Beobachtungen zur Verfügung. Die paarweise Auswertung misst Prognosegüte und das Dashboard zeigt die getrennten virtuellen Konten. Ein belastbarer Nachweis des Mehrwerts der Semantik erfordert ausreichend gepaarte Daten über mehrere Marktphasen.
# HebeL-Engine
