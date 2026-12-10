# BTCUSDT mit Nachrichten und lokalem Qwen am 10. Dezember 2026

Qwen verarbeitete sechs echte Meldungen. In 55 der 56 abgeschlossenen Kursfenster dominierte dieselbe Meldung. Mit den regulären 30 Mindestfällen konnten Semantic und Combined keine Prognose zur Bewertung abgeben. Ein Vorteil durch Nachrichten ließ sich auf diesen Daten nicht messen. Alle drei Konten blieben bei 1.000 USDT, ohne Gebühren, Drawdown oder abgeschlossene Trades.

| Variante | Bewertete Prognosen mit Nachrichten | Brier | Bewertete Prognosen ohne Nachrichten | Brier |
|---|---:|---:|---:|---:|
| Technical | 26 | 0,4759 | 26 | 0,4759 |
| Semantic | 0 | – | 0 | – |
| Combined | 0 | – | 26 | 0,4759 |

Die Null-Drift-Referenz erreichte auf den 26 technischen Fenstern 0,5009. Ohne Nachrichten verwendet Combined die technische Prognose. Mit aktivem Nachrichtenkontext verlangte die Engine vergleichbare historische Ereignisse. Auch in der diagnostischen Auswertung mit zwei Mindestfällen blieb die Zahl gemeinsam bewerteter Fenster bei null. Technical lieferte dann 54 Prognosen (Brier 0,5702, Referenz 0,5213).

Die 719 Bybit-Tickerupdates ergaben 56 vollständige und ein verworfenes Kursfenster. Außerhalb der Strategiekonten wurden 16.128 Paare von Ausführungsversuchen ausgewertet. Je 15.696 Versuche wurden bei normalen und erhöhten Kosten ausgeführt, ohne simulierte Liquidation.

## Messaufbau

Der vorab festgelegte Test lief 15 Minuten auf öffentlichen Bybit-Kursen für BTCUSDT. Technical, Semantic und Combined starteten mit je 1.000 simulierten USDT. Das Raster umfasste 288 Pläne. Der Prognosehorizont betrug zwölf Sekunden, der Mindestabstand der Stichproben 14 Sekunden. Kosten, Liquidationslimit und die Mindestzahl von 30 vergleichbaren Fällen entsprachen dem BTC-Markttest ohne Nachrichten. [Testprofil](2026-12-10-bybit-news.toml) · [Vorheriger Markttest](2026-12-10-bybit.md) · [Bybit-Marktdaten](https://bybit-exchange.github.io/docs/v5/market/tickers)

Zwölf RSS-Quellen wurden alle 30 Sekunden abgefragt. Für diesen Kaltstart durfte die Engine beim ersten Abruf auch Meldungen berücksichtigen, deren Veröffentlichungszeit laut Feed höchstens eine Stunde zurücklag. Ein Artikel wurde erst nutzbar, nachdem die Engine ihn abgerufen, eingebettet und die strukturierte Modellantwort empfangen hatte. Nachrichtenzeit, lokaler Fund und Abschluss der Inferenz wurden getrennt erfasst.

Lokal filterte `qwen3-embedding:0.6b` nach Themenrelevanz und Ähnlichkeit zu bereits verarbeiteten Meldungen. `qwen2.5:7b` extrahierte Entität, Ereignistyp, betroffene wirtschaftliche Kanäle, Schwere, Unsicherheit und Dauer. Für die Prognose ordnete die Engine die Entität einem konfigurierten Instrument, einem verwandten Markt oder der Makroökonomie zu. Unter den aktiven Signalen bestimmt das gewichtsstärkste den dominanten Nachrichtenfall. Wiederholte Kursfenster unter derselben dominanten Meldung können keinen Vorrat verschiedener Nachrichtenereignisse ersetzen.

Für den Kontrolllauf wurde die abgeschlossene Aufzeichnung offline mit identischen Kursereignissen und Zeitstempeln wiedergegeben. Jede Modellmeldung wurde in der Kontrollkopie am ursprünglichen Zeitpunkt durch einen regulären Zeitschritt ersetzt. Zusätzlich wurde vor der Live-Messung eine diagnostische Auswertung mit zwei Mindestfällen für beide Varianten festgelegt, falls weniger als 30 unterschiedliche dominante Nachrichtenfälle vorlagen. Diese kleinere Schwelle beeinflusst auch die Mindestzahl ausgeführter Plansimulationen. Die Handelsresultate des Primärlaufs verwenden die reguläre Schwelle. [Vergleichsskript](compare_news.py)

## Fachliche Stichprobe

Zwei Meldungen von The Block und die mögliche Doppelverarbeitung einer bei Decrypt und Yahoo erschienenen Geschichte wurden vor der ersten Inferenz des Markttests zur Kontrolle ausgewählt. Die Zuordnung zu den Nachrichten erfolgte über die Kennung aus Feed-Adresse und RSS-Eintrags-ID.

- **Bitcoin-Liquidationen.** Qwen ordnete die Meldung über liquidierte Long-Positionen dem richtigen Vermögenswert zu. Als einzige wirtschaftliche Wirkung gab es einen Rückgang des verfügbaren BTC-Angebots an. Aus dem Volumen geschlossener Derivatepositionen folgt das nicht. Die Engine übernahm diese ungestützte Wirkung als Eingabe. [Originalmeldung](https://www.theblock.co/news/markets/2026-12-10-bitcoin-long-liquidations-near-10-billion-q4-second-highest-on-record-454274)
- **Ethereum-Upgrade.** Qwen erkannte Ethereum. Die Engine ordnete der Meldung entsprechend keine BTC-Exposure zu. Qwen klassifizierte das Verschieben von Protokolländerungen als Regulierung, obwohl der Artikel eine technische Entscheidung beschreibt. Alle zehn wirtschaftlichen Wirkungen blieben offen. [Originalmeldung](https://www.theblock.co/news/ecosystems/2026-12-10-ethereum-shelves-non-critical-upgrades-race-quantum-safe-consensus-buterin-says-454252)
- **Doppelt verbreitete Meldung.** Decrypt und der BTC-Feed von Yahoo enthielten dieselbe Geschichte zum US-Gesetzesvorschlag. Beide Artikelkennungen lagen beim Start innerhalb der Zeitgrenze. Nur die Decrypt-Version erzeugte ein Modellsignal. Aus der Aufzeichnung lässt sich die genaue Filterstufe der Yahoo-Version nicht bestimmen. [Originalmeldung](https://decrypt.co/384971/bitcoin-senator-final-crypto-bill-quantum-fork-threat)

Alle sechs Signal-IDs ließen sich auf ihren RSS-Eintrag zurückführen. Drei Meldungen wurden Bitcoin zugeordnet, drei blieben außerhalb der BTC-Zuordnung. Fünf waren vor dem Start veröffentlicht worden. Die sechste erschien um 19:30 UTC, wurde um 19:34:43 entdeckt und um 19:34:50 verarbeitet. Qwen gab dafür die Entität `unknown` zurück. Bei Ende des Tests meldeten alle zwölf Quellen erfolgreiche HTTP-Antworten (200 oder 304).

## Modellversionen

Ollama 0.40.21 führte beide Modelle lokal auf einer RTX 3060 aus. Vor der ersten Marktbeobachtung wurden die API und die strukturierte Extraktion mit einer synthetischen Testmeldung geprüft. Der Markttest startete anschließend mit leerem Ereignisspeicher und bezog seine Nachrichten über die konfigurierten Feeds.

| Aufgabe | Modell | SHA-256 des Ollama-Manifests |
|---|---|---|
| Relevanz und Ähnlichkeit | `qwen3-embedding:0.6b` (Q8_0) | `ac6da0dfba84a81fdbfbaf330198c33cd77c4cdfc53e8bc50eb581914a15621d` |
| Strukturierte Ereignisse | `qwen2.5:7b` (Q4_K_M) | `845dbda0ea48ed749caafd9e6037047aa19acfcfd82e704d7ca97d631a0b697e` |

Das Ollama-Journal belegt im Aufnahmefenster sechs erfolgreiche Chat- und neun erfolgreiche Embedding-Anfragen einschließlich der Themeneinbettungen. Die medianen HTTP-Dauern betrugen 3,375 s und 47,7 ms.

## Zeitmessung und Nachtest

Der Primärlauf erfasste 900,000 s auf der monotonen Uhr. Der erste und letzte aufgezeichnete Ereigniszeitpunkt laut UTC waren 19:25:53.716 und 19:40:36.136. Bei fünf der sechs Meldungen lag der UTC-Stempel des Embeddingabschlusses 176 bis 344 ms vor dem Stempel des Feedfunds. Nur die sechste UTC-Kette war vollständig geordnet. Die genaue Ursache der Uhrabweichung wurde nicht gemessen. Die sechs Inferenzaufrufe und die Reihenfolge der Prozessstufen lassen sich unabhängig davon im lokalen Modellserver beziehungsweise im Programmablauf nachvollziehen.

Ab Alpha 5 misst die Engine die Dauer jeder Stufe seit dem Feedfund mit einer monotonen Uhr und erhält die ursprünglichen UTC-Zeiten. Das Dashboard verwendet die monotonen Werte, wenn sie vorliegen. Beim anschließenden 90-s-Papertest auf neuen BTCUSDT-Kursen lieferten alle fünf echten Qwen-Signale vollständig geordnete Stufenzeiten. Vom Fund bis zur fertigen Extraktion vergingen einschließlich Warteschlange 6,336 bis 66,144 s. Die 72 Tickerupdates ergaben fünf abgeschlossene Kursfenster. Dieser Nachtest prüft die Messung der Laufzeiten und geht separat in die Auswertung ein.

Die Aufnahme des Nachtests heißt `runs/20261210T194341.454Z-1889861-0`, ihre SHA-256 lautet `b01989ab0c8bcb72eba3501576b745872dc8f4a5fa7a184bfa795ddef2509015`. Der finale Alpha-5-Build reproduzierte den vollständigen Snapshot der getesteten Fassung. Ein separater Regressionstest erzwingt drei rückläufige UTC-Stufen und prüft gleichzeitig die monotonen Dauern.

## Reproduktion des Primärlaufs

Aufnahme-Commit `4ac0a51`, Sitzungsordner `runs/20261210T192553.714Z-1765543-0`, SHA-256 der originalen `replay.jsonl` `c22c0b5286948ca47d457a7e0052d78d71565d51b48546a531884f69c7b1ae76`. Alle 4.438 Ereignisse wurden erneut durch die Engine verarbeitet. Das Ergebnis entsprach dem Live-Snapshot vor dem Stopp. Alpha 5 reproduzierte auch diesen ursprünglichen Snapshot vollständig. Das lokale Archiv `runs/2026-12-10-bybit-news.tar.gz` enthält beide Aufzeichnungen, ihre effektiven Konfigurationen und die Nachweise zu Inferenz, Quellen und Kontrolllauf.

```bash
cargo build --release --locked
target/release/semantic-leverage-engine --paper-test 900 experiments/2026-12-10-bybit-news.toml
python3 experiments/compare_news.py runs/20261210T192553.714Z-1765543-0
```
