# Semantic Leverage Engine v0.5.0-alpha.5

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

## Börse im Dashboard verbinden

Unter **Exchange settings** stehen Binance und Bybit für lineare USDT-Perpetuals zur Auswahl. Gib das Symbol ein, beispielsweise `BTCUSDT` oder `ETHUSDT`. **Test connection** prüft, ob der Kontrakt handelbar ist, und zeigt aktuelle Bid-, Ask- und Mark-Preise. Die Börse muss aus dem Netzwerk des Backend-Servers erreichbar sein.

**Start recorded run** prüft die Verbindung erneut und speichert den bisherigen Lauf als Checkpoint. Der neue Lauf speichert Konfiguration und Replay-Datei in seinem eigenen Verzeichnis unter `runs/`. Die drei Portfolios, Modellhistorien und Kalibrierungsdaten beginnen dort neu. Die allgemeinen Risiko- und Kosteneinstellungen stammen aus der Startkonfiguration. Für den ersten Lauf beim Prozessstart aktiviert `--record` die Aufzeichnung. Ein späterer Prozessstart lädt die Startkonfiguration oder setzt einen per `--resume` gewählten Lauf fort.

Das Dashboard nutzt `POST /api/exchanges/check` und `POST /api/exchanges/start` mit einem JSON-Objekt wie `{"exchange":"bybit","symbol":"BTCUSDT"}`. `GET /api/status` liefert die aktive Börse, das Symbol und die Sitzungs-ID.

## Läufe, Charts und Export

- **Runs** zeigt den laufenden Versuch als **Active** und vorhandene gespeicherte Läufe als **Inactive**. Die Auswahl **All** zeigt beide, aktive zuerst. Die Suche findet Symbol, Börse, Datum und Lauf-ID.
- Ein ausgewählter Lauf zeigt die zuletzt verfügbaren Portfolio-Kurven. **CSV** exportiert Equity, Zeitstempel in UTC-Millisekunden und Portfolio. **JSON** exportiert den Portfolio-Zustand. **JSONL** lädt die Rohaufzeichnung eines inaktiven Laufs herunter. Ein regulärer Stopp oder Wechsel schließt die Replay-Datei ab.
- **Run backtest** wertet eine abgeschlossene Aufzeichnung im selben Replay-Modell wie die CLI aus. **Backtest JSON** lädt den daraus erzeugten Bericht herunter. Ein Ausführungsbericht enthält Kennzahlen und die letzte verfügbare Equity-Zeitreihe.
- **Market chart** zeigt geschlossene Ein-Minuten-Kerzen mit Volumen für das gesuchte USDT-Perpetual. Die Fenster umfassen 30, 60 und 120 Minuten. Maus oder Pfeiltasten zeigen die OHLC-Werte der ausgewählten Kerze. Der Markt-CSV-Export enthält die Kerzen im sichtbaren Fenster. Die Marktauswahl im Chart ist unabhängig vom aktiven Paper-Lauf.

Der Run-Katalog läuft unter `GET /api/runs`, der Portfolio-Zustand unter `GET /api/runs/:id`, Replay unter `POST /api/runs/:id/backtest` und der Export unter `GET /api/runs/:id/export/:format`. Die öffentlichen Daten für die Marktsuche und den Chart liefert das Backend über `GET /api/market/symbols` und `GET /api/market/candles`.

## Marktdaten und wirtschaftliche Merkmale

- Für Binance verarbeitet die Engine Best Bid und Ask, sichtbare Mengen sowie Mark Price und Funding aus getrennten WebSockets. Geschlossene 1-Minuten-Kerzen und Open Interest kommen über öffentliche REST-Endpunkte. [Binance-WebSocket-Routing](https://developers.binance.com/docs/derivatives/usds-margined-futures/websocket-market-streams/Important-WebSocket-Change-Notice) · [Binance-Marktdaten](https://developers.binance.com/en/docs/catalog/core-trading-derivatives-trading-usd-s-m-futures/api/rest-api/market-data)
- Bybit liefert Bid, Ask, sichtbare Mengen, Mark Price und Funding über den öffentlichen Ticker. Der Abruf erfolgt ungefähr jede Sekunde bei erfolgreicher Verbindung. Die Engine übernimmt zudem Open Interest und geschlossene 1-Minuten-Kerzen. In den Bybit-Kerzen fehlt das Taker-Kaufvolumen, daher zeigt das Dashboard das Volumen-Delta als fehlend an. [Bybit-Ticker](https://bybit-exchange.github.io/docs/v5/market/tickers) · [Bybit-Kerzen](https://bybit-exchange.github.io/docs/v5/market/kline)
- Die geschlossenen Kerzen liefern EMA, SMA, RSI, MACD, ATR, Bollinger-Bänder, VWAP, Support und Resistance sowie Volumen-Delta und historische Volatilität. VWAP verwendet Quote-Volumen geteilt durch Basisvolumen über 20 Kerzen. Das Volumen-Delta stammt aus dem Taker-Kaufvolumen der Kerzen. Offene Kerzen bleiben außen vor.
- Qwen-Embeddings vergleichen RSS-Auszüge mit konfigurierbaren Themen. Nahe Duplikate werden per Kosinusähnlichkeit aussortiert. Für relevante Artikel extrahiert Qwen ein typisiertes Ereignis mit betroffener Entität, Schwere, Unsicherheit und geschätzter Dauer. Die wirtschaftlichen Kanäle umfassen Nachfrage, Produktionskapazität, Produktionskosten, Liquidität, Finanzierungskosten, verfügbares Angebot, Reputationsrisiko, regulatorisches Risiko, Markterwartung und Lieferkettendruck. [Ollama-Embeddings](https://docs.ollama.com/api/embed) · [Strukturierte Ausgaben in Ollama](https://docs.ollama.com/capabilities/structured-outputs)
- Der JSON-Vertrag lässt ausschließlich wirtschaftliche Felder zu. Relevanz und Neuheit kommen aus dem Embedding-Vergleich. Die Engine gewichtet beobachtete Effekte nach Alter, Relevanz, Neuheit, Schwere und Unsicherheit. Unbekannte Effekte bleiben als fehlende Werte erhalten.

Ollama und öffentliche REST-Abfragen laufen in eigenen Tasks. Die Engine verarbeitet frische Kurse und überwacht offene virtuelle Positionen bei Kursänderungen. Der Nachrichtenabruf akzeptiert bis zu 8 MB pro RSS-Antwort und hält Auszüge nur im RAM. Nach einem Modellfehler bleibt ein Artikel bis zum Gültigkeitsende in der begrenzten Warteschlange. Beim ersten erfolgreichen Abruf dient der bestehende Feed-Bestand standardmäßig als Ausgangspunkt. Mit `news.include_recent_on_start = true` prüft die Engine auch Einträge aus diesem ersten Abruf, deren Veröffentlichungszeit in `max_age_secs` liegt. Ein Signal steht erst nach der tatsächlichen Modellantwort für nachfolgende Kursfenster zur Verfügung. Das Auditlog speichert abgeleitete Ereignisse und Herkunft, einschließlich der extrahierten Entität, ohne den RSS-Titel oder Auszug als eigene Felder zu übernehmen. Ollama kann eigene Logs und Caches führen.

RSS-Abruf, Embedding-Filter und Qwen-Extraktion laufen als getrennte asynchrone Stufen. Bis zu vier RSS-Abrufe überlappen sich. Der Abrufplan richtet sich nach `poll_secs`, unabhängig vom Modellfortschritt. Die Stufen halten begrenzte Warteschlangen mit bis zu 256 Artikeln vor dem Embedding und 32 ausgewählten Artikeln vor Qwen sowie begrenzte Wiederholungen. Bei einem Fehler wiederholt nur die betroffene Stufe ihre Arbeit. Das Frischefenster gilt vor und nach der Auswertung. `max_items_per_poll` begrenzt Qwen-Anfragen einschließlich Wiederholungen pro rollendem `poll_secs`-Fenster. Neue Ereignisse speichern monotone Millisekunden seit dem Feedfund für Embeddingabschluss, Beginn der Extraktion und Empfang der Modellantwort. Die UTC-Zeiten bleiben für den Abgleich mit den Quellen erhalten.

Die Standardkonfiguration enthält acht Feeds. Hinzu kommen BEA-Veröffentlichungen zur US-Wirtschaft, das Federal Register für US-Regulierung und der Kraken-Statusfeed für Störungen und Wartungen auf dem Kryptomarkt. [BEA](https://www.bea.gov/resources/for-developers) · [Federal Register](https://www.govinfo.gov/feeds) · [Kraken Status](https://status.kraken.com/)

`news.feeds` akzeptiert URLs und Einträge mit `name`, `url` und optionaler `category`. Jeder Abruf hat ein eigenes Zeitlimit. Wenn der Anbieter `ETag` oder `Last-Modified` mitliefert, fragt der nächste Abruf nach Änderungen. Nach einer vollen Artikelwarteschlange wird erneut der vollständige Feed angefordert, damit noch nicht aufgenommene Einträge wieder geprüft werden können.

Der Bereich *News sources* zeigt pro Feed die Antwort, die letzte erfolgreiche Prüfung, die Abrufdauer, die Zahl der Einträge mit Zeitstempel im zuletzt gelesenen Feed und die Zahl der beim letzten Abruf eingereihten Artikel. HTTP 304 zählt als erfolgreiche Prüfung eines unveränderten Feeds. Abruffehler, fehlerhafte Feeds und volle Warteschlangen sind separat sichtbar. Diese Betriebsdaten stehen in `/api/status` unter `news_feeds`.

`[news.exposures.BTCUSDT]` definiert Namen und Aliasse für das Instrument, zugehörige Märkte und die Makroökonomie. Die Zuordnung vergleicht den vollständigen normalisierten Namen. Wirtschaftliche Kanäle aus diesen drei Bereichen werden getrennt aggregiert. Für die Makrogruppe gelten Geldpolitik, Fiskalpolitik, Makrodaten und Regulierung als zulässige Ereignistypen. Meldungen ohne zuordenbare Entität bleiben im Auditlog und erscheinen als außerhalb der konfigurierten Zuordnung. Ohne einen Abschnitt für das aktuelle Symbol qualifiziert sich nur der Symbolname selbst.

## Drei vergleichbare Varianten

| Variante | Eingang für die Prognose |
|---|---|
| Technical | Trend, historische Volatilität, Handelsfluss und Derivatedaten |
| Semantic | Wirtschaftliche Effekte aus relevanten Nachrichten |
| Combined | Technische Merkmale und wirtschaftliche Effekte. Bei fehlenden Nachrichten verwendet die Variante ihre technische Basis. |

Alle Varianten starten mit demselben virtuellen Guthaben und verwenden dasselbe Kandidatenraster, dieselben Kosten, dieselbe virtuelle Ausführung und dieselben Risikoregeln. Die Kontostände entwickeln sich unabhängig. Marktpreise und Orderbuchtiefe werden auch für die Ausführung der semantischen Variante benötigt.

Die statistische Suche vergleicht Merkmalsgruppen historischer Beobachtungen. Trend und Volatilität haben je einen Repräsentanten. RSI, SMA und weitere verwandte Indikatoren erscheinen zur Diagnose im Dashboard. Volumen-Delta und Orderbuch-Imbalance bilden eine Gruppe für den Handelsfluss. Funding und Open Interest teilen sich eine Gruppe für den Derivatmarkt. Dadurch führt die Anzeige korrelierter Indikatoren zu keiner mehrfachen Gewichtung.

Technical bevorzugt Fälle aus demselben Marktregime. Semantic bevorzugt übereinstimmende Typen des dominanten Nachrichtenereignisses. Combined berücksichtigt beide Merkmale. Die Suche nimmt zuerst übereinstimmende Fälle auf und erweitert bei zu wenigen Treffern schrittweise auf Fälle mit fehlender Klassifizierung oder abweichender Kategorie. Die numerische Ähnlichkeitsgrenze und der Mindestumfang der Stichprobe gelten in jeder Stufe. Innerhalb einer Stufe bestimmt die numerische Distanz die Reihenfolge. `semantic_weight` steuert den Anteil der wirtschaftlichen Distanz in Combined. Der Standardwert beträgt 0,5.

Das Marktregime verwendet abgeschlossene Ein-Minuten-Kerzen. Die Differenz von EMA12 und EMA26 geteilt durch ATR14 bestimmt steigenden, fallenden oder seitwärts laufenden Trend. Die Volatilität der letzten 20 Kerzenrenditen wird mit der Volatilität davor verglichen. Ein Verhältnis oberhalb von 1,5 gilt als erhöht und eines unterhalb von zwei Dritteln als ruhig. Das Dashboard zeigt das aktuelle Regime und die Zahl der ausgewählten Fälle mit übereinstimmender Kategorie.

## Kursverteilung und Optimierung

1. Die Engine speichert bei Beginn eines Beobachtungsfensters seine Merkmale und die vorhandenen Prognosen. Im Verlauf zeichnet sie vier Mid-Price-Punkte auf. Einen Pfad mit fehlenden Zeitpunkten verwirft sie. Für Technical und die technische Basis von Combined bleiben die letzten 512 abgeschlossenen Pfade verfügbar. Für die semantische Suche behält die Engine zusätzlich bis zu 4.096 unterschiedliche dominante Ereignis-IDs mit je einem abgeschlossenen Referenzpfad. Diese Sammlung bleibt über reguläre Checkpoints erhalten.
2. Für jede Variante bilden hinreichend ähnliche abgeschlossene Pfade eine empirische Verteilung. Jeder ausgewählte Pfad erhält die gleiche Masse. `/api/status` liefert die Pfade in Basispunkten, Quantile an allen vier Zeitpunkten, die Häufigkeit für fallende, unveränderte und steigende Endpreise sowie ein deskriptives Wilson-Intervall für die Aufwärtshäufigkeit.
3. Dieselben beobachteten Marktfenster liefern je Kandidat virtuelle Nettorenditen für eine konkrete Positionsgröße. Jeder Versuch verwendet die vorhandene Ausführungssimulation zweimal. Der zweite Durchlauf erhöht Gebühren und Slippage mit `decision.cost_stress_factor`. Für die Entscheidung pro Beobachtung zählt das schlechtere Nettoergebnis. Ausdrücklich abgelehnte Einstiege gehen mit null Rendite ein. Für jeden Kandidaten verlangt die Engine genügend ausgeführte Versuche in beiden Kostenvarianten.
4. Eine Prognose zählt zur Auswertung, wenn sie vor dem beobachteten Kursfenster vorlag. Semantic und Combined mit Nachrichten lassen den aktuellen dominanten Ereignisschlüssel bei der Nachbarsuche außen vor. Mehrere Fenster mit demselben Schlüssel erzeugen gemeinsam höchstens einen semantischen Referenzpfad und einen gepaarten Vergleich. `min_samples` verlangt im semantischen Modell entsprechend viele unterschiedliche vergleichbare Ereignisse. Eine ID identifiziert einen Feed-Eintrag, dessen Inhalt die vorgelagerte Embedding-Deduplikation passiert hat. Verschiedene IDs können weiterhin korrelierte Ereignisse repräsentieren.

### Paper-Entscheidung und Positionsgröße

Die Engine gruppiert ähnliche abgeschlossene Beobachtungen anhand ihres Startzeitpunkts in disjunkte Zeitblöcke. Der Block umfasst `decision.block_windows` Sampling-Intervalle. Bei ungleichen Blockgrößen misst `(Σ nᵢ)² / Σ nᵢ²` die effektive Stichprobengröße in Blockeinheiten. Unterhalb von `decision.min_effective_blocks` bleibt die Entscheidung bei No Trade. Forecasts nutzen bis zu 64 Vergleichsfälle und die Ausführungsprüfung bis zu 160. Höhere geforderte Stichprobengrößen können diese Obergrenzen bis zum Speicherlimit erhöhen.

Für jede Strategie berechnet die Engine `log(1 + Netto-PnL / Kontokapital)`. Ein deterministischer Block-Bootstrap zieht dieselben Zeitblöcke für alle verglichenen Strategien und bildet über deren standardisierte Abweichungen eine gemeinsame untere Wachstumsgrenze. Die Korrektur berücksichtigt die drei Experimentalgruppen und das separate Budget für die Liquidationsprüfung. `confidence_z` legt den kleinsten Unsicherheitsmultiplikator fest. Nur eine positive untere Grenze oberhalb von `min_edge_bps` kann eine Paper-Position auslösen. [Block-Bootstrap](https://doi.org/10.1214/aos/1176347265) · [Bonferroni-Korrektur](https://www.itl.nist.gov/div898/handbook/prc/section4/prc473.htm)

Die Implementierung verarbeitet die unabhängigen Bootstrap-Ziehungen eines Zeitblocks in zusammenhängenden Speicherbereichen. Der Release-Benchmark lässt sich mit `cargo test --release --locked benchmark_warm_assessment -- --ignored --nocapture` wiederholen. Auf einem Ryzen 9 7900X sank die Medianzeit einer vollständigen technischen Entscheidung mit 160 Fenstern, 80 Blöcken und 288 Plänen von 5,864 auf 2,897 ms. Dafür liefen beide Builds abwechselnd je sechsmal auf demselben logischen Kern. Die serialisierten Ergebnisse des Benchmarks waren identisch.

Weitere Grenzen gelten für den empirischen CVaR der schlechtesten 1 % der beobachteten Verluste, den höchsten beobachteten Einzelverlust und die korrigierte obere Binomialgrenze für Blöcke mit mindestens einer simulierten Liquidation. Bei der Liquidationsprüfung zählen nur Blöcke mit ausgeführten Positionen. Abgelehnte Einstiege zählen zur Wachstumsberechnung, können aber das Liquidationsrisiko nicht verdünnen. Bei höchstens 100 Fällen entspricht der CVaR₉₉ dem höchsten beobachteten Verlust. Die Grenzen beziehen sich auf das aktuelle Kontokapital. Das Binomialmodell setzt für die berücksichtigten Zeitblöcke Unabhängigkeit und eine gemeinsame Wahrscheinlichkeit für mindestens eine Liquidation voraus. Abhängigkeit zwischen Blöcken, wechselnde Marktregime und wiederholte Entscheidungen im Zeitverlauf können die tatsächliche Unsicherheit erhöhen. Ein synthetischer Test dieses Ablaufs misst technische Funktion und Reproduzierbarkeit.

`decision.notional_grid` enthält die Positionswerte, die simuliert und in derselben Höhe ausgeführt werden. Eine leere Liste verwendet `sample_notional` aus älteren Konfigurationen. Risikobudget, `decision.max_notional`, maximaler Margin-Anteil und sichtbare Liquidität können Größen ausschließen. `decision.leverage_mode = "fixed"` wählt `decision.fixed_leverage`. Der adaptive Modus verwendet `leverage_grid`. Die Margin ist der Positionswert geteilt durch den Positionshebel. Der effektive Portfoliohebel ist der Positionswert geteilt durch das Kontokapital.

### Intervallkalibrierung und Referenz

Das rohe 80-%-Band verwendet die sortierten Renditen der ausgewählten Pfade an einem einzelnen Prognosezeitpunkt. Bei `n` Pfaden und `k = n / 10` (ganzzahlige Division) sind die Grenzen die Werte an den nullbasierten Positionen `k` und `n − 1 − k`. Höchstens ein Zehntel der beobachteten Werte liegt jeweils strikt unter oder über dem Band. Bei zwölf verschiedenen Werten von 0 bis 11 reicht das Band von 1 bis 10 und enthält zehn Werte. Gleiche Werte an einer Grenze zählen alle als Treffer.

Für jeden der vier Prognosezeitpunkte misst die Engine den Abstand des beobachteten Werts zum vorab erzeugten Band. Pro Variante fließen die letzten bis zu 128 abgeschlossenen Prognosen in eine eigene Korrektur ein. Ab 20 beobachteten Fehlerwerten zeigt die Engine zusätzlich ein angepasstes 80-%-Zielintervall an. Die aktuell bewertete Beobachtung fließt erst nach der Bewertung in spätere Intervalle ein. Bei Marktregimewechseln kann sich die gemessene Abdeckung vom Zielwert unterscheiden. [Intervallkalibrierung](https://arxiv.org/abs/1905.03222)

Der Vergleich enthält eine Null-Drift-Referenz, die beobachtete Kurspfade mit ihren gespiegelten Pfaden kombiniert. Die Referenz eröffnet keine Positionen. Die gepaarte Intervallauswertung berücksichtigt ausschließlich gemeinsame Fenster mit angepassten Intervallen für alle drei Varianten und die Referenz. Sie zeigt die Abdeckung und den Intervallscore für Rohband und angepasstes Band auf denselben Fenstern. Der Intervallscore bewertet sowohl die Breite als auch die Größe verfehlter Grenzen. Niedrigere Werte sind besser. [Intervallscore](https://sites.stat.washington.edu/raftery/Research/PDF/Gneiting2007jasa.pdf#page=13)

Unter `result.evaluation[].vs_zero_drift` vergleicht der Replay-Bericht jede Variante zusätzlich auf ihren eigenen gemeinsamen Fenstern mit der vorab berechneten Referenz. Dadurch kann das Dashboard auch bei deaktivierten Nachrichten den technischen Brier Skill Score anzeigen. Er beträgt `1 − Summe der Modellverluste / Summe der Referenzverluste`. Positive Werte bedeuten geringeren Brier-Verlust, negative Werte höheren. Das Feld ist bei null gemeinsamen Fenstern leer. Bei perfekter Referenz bleibt nur der relative Skill leer. Alte Checkpoints sammeln dieses neue Kennzahlenpaar ab der Fortsetzung.

### Stochastische Eigenschaften mit Lean prüfen

```bash
(cd formal && lake build)
cargo test --locked
```

Lake verwendet die in `formal/lean-toolchain` festgelegte Lean-Version. Die Beweise benötigen nur die Lean-Standardbibliothek.

- Für jede nichtleere, aufsteigend sortierte Stichprobe beweist Lean die Schranke je Rand und mindestens 80 % empirische Masse im geschlossenen Rohband. Für die Kalibrierung zeigt Lean, dass der Rang `ceil(4(n+1)/5)` bei gleichwahrscheinlicher Position des nächsten Fehlers eine Abdeckung von mindestens 80 % pro Prognosezeitpunkt ergibt. Gleiche Fehlerwerte sind eingeschlossen. Bei austauschbaren Fehlern gilt dieses Rangargument. Für die rollende Marktauswertung misst die Engine die tatsächlich erreichte Abdeckung. [Lean-Beweis](formal/Hebel.lean) · [Statistischer Hintergrund](https://arxiv.org/abs/2107.07511)
- Die Häufigkeiten für fallende, unveränderte und steigende Endpreise sind nichtnegativ und summieren sich in exakter Arithmetik zu eins. Der erwartete Brier-Score hat sein eindeutiges Minimum bei der zugrunde liegenden Verteilung. Für jede andere Prognose wächst er genau um die Summe der quadrierten Wahrscheinlichkeitsabweichungen. [Lean-Beweis](formal/ForecastScores.lean)
- Für eine feste Prüfung unter dem Binomialmodell beweist Lean, dass die Wahrscheinlichkeit einer zu niedrigen exakten oberen Liquidationsgrenze höchstens `α` beträgt. Bei null Treffern in `n > 0` Blöcken besteht eine vorgegebene Obergrenze `p` die exakte Prüfung genau dann, wenn `(1 − p)ⁿ ≤ α`. Bei der Freigabe prüft die Engine die Binomialwahrscheinlichkeit direkt am konfigurierten Limit. Sie rundet die Rechenschritte auf die sichere Seite. Liegt diese obere Näherung über dem Fehlerbudget, bleibt die Position gesperrt. Die angezeigte Risikogrenze berechnet sie separat durch numerische Inversion. Wiederholte Entscheidungen im Zeitverlauf haben jeweils ihr eigenes Prüfereignis. [Lean-Beweis](formal/Liquidation.lean)
- Für den empirischen CVaR₉₉ beweist Lean, dass die mittleren Verluste des oberen Prozents einschließlich der anteilig gewichteten Randbeobachtung genau das Minimum der Expected-Shortfall-Zielfunktion ergeben. Der Wert liegt zwischen der Verlustschwelle und dem größten beobachteten Verlust. Rust selektiert nur den oberen Teil der Stichprobe. Bis einschließlich 100 Fälle übernimmt es den Maximalverlust direkt. Dadurch kann sich eine Entscheidung genau an der Risikoschwelle um eine frühere Rundungsabweichung ändern. [Lean-Beweis](formal/TailRisk.lean)
- Die Engine verwendet 511 Bootstrap-Ziehungen. Liegt das Wachstumsbudget unter `1/512`, verwendet sie 1023. Lean weist nach, dass der gewählte Bootstrap-Rang existiert und das zugeteilte Budget einhält. Der Beweis betrifft die Auflösung der Monte-Carlo-Ränge. Die Güte des Block-Bootstraps auf Marktdaten hängt zusätzlich von der Wahl der Zeitblöcke und ihrer Abhängigkeit ab. [Lean-Beweis](formal/Bootstrap.lean)

Die Lean-Modelle rechnen mit ganzen und rationalen Zahlen. Rust verwendet für Renditen und Scores `f64`. Beim Erweitern des Bands rundet Rust einen positiven Korrekturradius um einen darstellbaren Schritt nach oben. So bleiben auch Beobachtungen eingeschlossen, deren gerundeter Fehler genau auf der Schwelle liegt. Lean und Rust prüfen dieselben Beispieldaten für Bandgrenzen, Richtungswahrscheinlichkeiten, Kalibrierung und Brier-Score. Ein weiterer Test vergleicht den laufenden Paper-Simulator mit dessen Replay. Die Vorhersagegüte für spätere Marktphasen und der Handelsertrag sind empirische Fragen.

## Kurse aufzeichnen und den Vergleich wiederholen

Die Markttests vom 10. Dezember 2026 dokumentieren die virtuellen Konten für BTCUSDT und ETHUSDT. Ein separater BTC-Lauf mit lokalen Qwen-Modellen prüft Nachrichtenquellen, ausgewertete Ereignisse und die Prognosen gegenüber einem Kontrolllauf auf denselben Kursen. [Markttest ohne Nachrichten](experiments/2026-12-10-bybit.md) · [Markttest mit Nachrichten und Qwen](experiments/2026-12-10-bybit-news.md)

```bash
cargo run --release -- --record
# Nach dem Lauf mit Strg+C stoppen und SESSION durch den ausgegebenen Verzeichnisnamen ersetzen.
cargo run --release -- --replay runs/SESSION > vergleich.json
```

`--record` startet ein neues Experiment und schreibt `runs/SESSION/replay.jsonl`. Darin stehen Konfiguration, angenommene Markt- und Wirtschaftsereignisse, Verbindungsabbrüche und die Uhrzeit, zu der die Engine sie verarbeitet hat. Gespeichert werden die abgeleiteten Wirtschaftsereignisse. RSS-Auszüge und Embedding-Vektoren bleiben im RAM. Die Aufzeichnung wächst mit jedem verarbeiteten Ereignis.

`--replay` verwendet die gespeicherte Konfiguration und die ursprüngliche Reihenfolge. Die Wiedergabe läuft ohne Netzwerk, Ollama oder Dashboard-Server. `result.evaluation` enthält den gepaarten Prognosevergleich, `result.baseline_evaluation` die Null-Drift-Referenz und `result.portfolios` die virtuellen Konten zum Zeitpunkt des letzten aufgezeichneten Ereignisses. Die aktuelle Version kann Aufzeichnungen ab v0.2 neu auswerten. Der Bericht weist die verwendete Entscheidungsversion aus. Alte Aufzeichnungen durchlaufen die aktuelle Paper-Logik mit der im Lauf gespeicherten Konfiguration. Die ursprüngliche Konfiguration bestimmt, welche Entitäten im Replay zuordenbar sind. Im Bericht stehen beide Versionsnummern. Der reguläre Stopp schreibt den Abschluss der Aufzeichnung. Ein fehlender Abschluss oder eine rückläufige Ereignisuhr führt zu einer Fehlermeldung.

### Zeitlich begrenzter Paper-Test

`cargo run --release -- --paper-test 180 config.toml` sammelt drei Minuten lang öffentliche Marktdaten mit den konfigurierten Feed-Workern. Die Konfigurationsdatei ist optional. Der Befehl läuft ohne Dashboard, speichert Aufzeichnung und Checkpoint unter `runs/` und spielt die Aufzeichnung unmittelbar danach offline ab.

`cargo run --release -- --paper-test 180 --warm-start runs/TRAINING` übernimmt Konfiguration, historische Pfade und Intervallkorrekturen aus einer abgeschlossenen früheren Aufzeichnung. Der neue Test startet alle Portfolios mit dem konfigurierten Guthaben und setzt die Bewertungszähler auf null. `warm_start` im Bericht enthält die Trainingsquelle, deren letzten Ereigniszeitpunkt und die Zahl der übernommenen Pfade. `first_recorded_event_ms` zeigt den Beginn der neuen Aufzeichnung. Für einen erfolgreichen Test muss im neuen Zeitfenster mindestens eine weitere Beobachtung abschließen. Die neue Replay-Datei enthält ihren Trainingsstand und lässt sich auch ohne die Quelldatei wiedergeben.

Der JSON-Bericht auf stdout enthält die Dateipfade, den letzten frischen Quote, die Zahl abgeschlossener Beobachtungen und die drei virtuellen Portfolios. `replay_matches` vergleicht den vollständigen API-Snapshot unmittelbar vor dem Stopp mit dem Replay-Ergebnis. `forecast_evidence` zeigt je Variante, ob bei der letzten verfügbaren Entscheidung eine Prognose vorlag und wie viele vorab erstellte Prognosen bereits bewertet wurden. Der Bericht enthält auch den Vergleich mit der Null-Drift-Referenz und den letzten Entscheidungsgrund. Ein kurzer Lauf kann Beobachtungen sammeln, während alle Bewertungszähler noch bei null stehen.

`news_evidence` zählt im Messzeitraum eingegangene Wirtschaftssignale nach zugeordneter Exposure und zeigt die letzte Rückmeldung jeder Feed-Quelle. Der Bericht zählt die angeforderten Modell-Tags, gültige UTC-Reihenfolgen mit Quellenhost und gültige monotone Stufenzeiten separat. Für Aufzeichnungen vor Alpha 5 liegen nur UTC-Zeiten vor. Die Tags geben die angefragten Modellnamen an. Wie viele unterschiedliche dominante Ereignisse in abgeschlossenen Kursfenstern vorliegen, zeigen die gespeicherten Bestände zu Beginn und Ende. `scored_semantic_forecasts` zählt bewertete semantische Prognosen. `paired_evaluation` enthält die Scores aller drei Varianten auf denselben vorab prognostizierten Fenstern, `paired_zero_drift` die zugehörige Referenz. Bei fehlendem Nachrichtenkontext kann Combined auf technischer Grundlage eigenständig Prognosen abgeben.

`paper_trials` zählt die Ausführungstests auf abgeschlossenen Marktfenstern. Jedes vollständige Paar prüft denselben Plan einmal zu normalen und einmal zu erhöhten Kosten. Der Bericht weist ausgeführte Versuche und Liquidationen je Kostenszenario aus. Unvollständige Paare werden separat gezählt. Mehrere Pläne können denselben Kurspfad verwenden. Für den Kontostand eines Portfolios zählen ausschließlich dessen eigene Positionen. Beim Warmstart beginnen die Versuchszähler neu, beim Fortsetzen eines älteren Checkpoints ab dem Zeitpunkt der Fortsetzung.

`collection_status` lautet nach mindestens einer abgeschlossenen Beobachtung `observations_collected`. Ohne frische Quotes oder vollständiges Beobachtungsfenster enthält der Bericht `no_fresh_quotes` oder `no_completed_observations`. Beide Fälle liefern einen Fehlerstatus an die Shell. Auch bei einem Signal schreibt die Engine einen Checkpoint und prüft das Replay. Der Bericht weist den vorzeitigen Stopp aus.

## Neustart und Auswertung

### Ein Experiment mit historischen Beobachtungen starten

```bash
cargo run --release -- --record --warm-start runs/TRAINING
cargo run --release -- --replay runs/EVALUATION --train runs/TRAINING > vergleich.json
```

`--warm-start` verwendet eine abgeschlossene Aufzeichnung vor dem Startzeitpunkt. Die Engine übernimmt historische Kursfenster, Referenzpfade je Ereignis und Fehlerwerte der Intervallkalibrierung. Portfolios, offene Positionen und Bewertungszähler starten frisch. Die Aufzeichnung liefert die Konfiguration. Die normalen Mindeststichproben für eine Entscheidung gelten weiter.

Mit `--train` lässt sich eine eigenständige spätere Aufzeichnung offline mit diesem Anfangsstand auswerten. Beide Aufzeichnungen benötigen dieselben Einstellungen für Markt, Modell und Simulation. Der Dashboard-Port kann abweichen. Die Auswertung beginnt strikt nach dem Ende des Trainings und lernt während der Wiedergabe nur aus bereits abgeschlossenen Fenstern. Sie startet alle drei Varianten mit dem gleichen virtuellen Guthaben.

Eine mit `--record --warm-start` erzeugte Aufzeichnung enthält ihren historischen Anfangsstand und wird später mit `--replay` geöffnet. Der Bericht weist den Trainingszeitpunkt und die Zahl der übernommenen Fälle aus. Aufzeichnungen aus einem synthetischen Test liefern eine technische Prüfung des Ablaufs.

### Einen bestehenden Lauf fortsetzen

Bei Stopp über Strg+C oder SIGTERM unter Unix speichert die Engine in `runs/SESSION/checkpoint.json` die offenen virtuellen Positionen, abgeschlossene Beobachtungen und die Vergleichsmetriken. Offene Einstiegsanfragen und unvollständige Kursfenster werden verworfen. Ein Absturz erzeugt keinen neuen Checkpoint.

```bash
cargo run --release -- --resume runs/SESSION
```

Eine Fortsetzung verwendet die gespeicherte Konfiguration und ein neues Auditlog mit Verweis auf den Ursprungslauf. Offene Positionen werden erst mit frischen Quotes weiterbewertet. Checkpoints aus v0.1 enthalten andere Portfolioarme und Kalibrierungsdaten. Sie können mit ihrer ursprünglichen Version fortgesetzt werden. Für v0.2 beginnt ein neues Experiment.

Beim Fortsetzen eines Checkpoints aus v0.4 bleiben Portfolios und vorhandene Forecast-Beobachtungen erhalten. Für neue Paper-Entscheidungen sammelt die Engine zeitgestempelte Ausführungsversuche unter normalen und erhöhten Kosten. Ältere Shadow-Ergebnisse liefern dafür keine Evidenz. Beim Laden eines Checkpoints mit der früheren Banddefinition (bis v0.5.0-alpha.1) beginnen Prognosebewertung und Intervallkalibrierung für alle drei Varianten und die Null-Drift-Referenz erneut. Gespeicherte Pfade und Portfolios bleiben nutzbar. Historische Fälle ohne Regime oder Ereignistyp bleiben als Vergleichsfälle mit fehlender Klassifizierung verfügbar. Für die neuen Standardquellen und Instrument-Aliasse ist ein neuer Lauf mit der aktualisierten `config.toml` vorgesehen.

Die Simulation verwendet die oberste Orderbuchstufe und vereinfachte Margin-, Funding- und Liquidationsregeln. Für Kurs- und Funding-Ereignisse während eines Ausfalls stehen keine Beobachtungen zur Verfügung. Die paarweise Auswertung misst Prognosegüte und das Dashboard zeigt die getrennten virtuellen Konten. Ein belastbarer Nachweis des Mehrwerts der Semantik erfordert ausreichend gepaarte Daten über mehrere Marktphasen.
# HebeL-Engine
