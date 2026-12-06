const workspace = (() => {
    const get = id => document.getElementById(id);
    const labels = { binance: 'Binance', bybit: 'Bybit' };
    const colors = { Technical: '#fb827c', Semantic: '#c6d6ef', Combined: '#42dec5' };
    const price = new Intl.NumberFormat(undefined, { maximumSignificantDigits: 10 });
    const dateTime = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'short' });
    const runDate = new Intl.DateTimeFormat(undefined, { dateStyle: 'medium', timeStyle: 'medium' });
    const time = new Intl.DateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' });
    const grid = '#21394b';
    const axis = '#a1b3c5';
    let runs = [];
    let listVersion = '';
    let active;
    let selected;
    let filter = 'all';
    let equity;
    let report;
    let market;
    let requestedMarket;
    let marketSerial = 0;
    let range = 60;
    let hover = -1;
    let marketEdited = false;
    let symbolOptions = {};
    let listPending = false;
    let listRefresh = false;
    let listFailed = false;
    let followTarget;
    let replayPending = false;

    async function request(url, options) {
        const response = await fetch(url, { cache: 'no-store', ...options });
        const payload = await response.json().catch(() => null);
        if (!response.ok || !payload) throw new Error(payload?.error || 'Data is temporarily unavailable.');
        return payload;
    }

    function message(id, text, failed = false) {
        const node = get(id);
        node.textContent = text;
        node.classList.toggle('red', failed);
    }

    function pressed(group, item) {
        for (const button of get(group).querySelectorAll('button')) {
            button.setAttribute('aria-pressed', String(button === item));
        }
    }

    function download(name, type, content) {
        const url = URL.createObjectURL(new Blob([content], { type }));
        const link = document.createElement('a');
        link.href = url;
        link.download = name;
        link.click();
        setTimeout(() => URL.revokeObjectURL(url), 1000);
    }

    function frame(id) {
        const canvas = get(id);
        const { width, height } = canvas.getBoundingClientRect();
        if (width < 2 || height < 2) return null;
        const scale = window.devicePixelRatio || 1;
        canvas.width = Math.round(width * scale);
        canvas.height = Math.round(height * scale);
        const ctx = canvas.getContext('2d');
        if (!ctx) return null;
        ctx.scale(scale, scale);
        ctx.font = '10px ui-monospace, monospace';
        ctx.fillStyle = axis;
        return { ctx, width, height };
    }

    function line(ctx, x1, y1, x2, y2, color) {
        ctx.strokeStyle = color;
        ctx.beginPath();
        ctx.moveTo(x1, y1);
        ctx.lineTo(x2, y2);
        ctx.stroke();
    }

    function barsInRange() {
        if (!market?.candles?.length) return [];
        const last = market.candles.at(-1).close_ms;
        return market.candles.filter(candle => candle.close_ms > last - range * 60_000);
    }

    function marketGeometry(width, height, bars) {
        const left = 2, right = width - (width < 440 ? 67 : 84), top = 11, bottom = height - 33;
        const end = bars.at(-1).close_ms + 30_000;
        const start = bars[0].close_ms - 30_000;
        const high = Math.max(...bars.map(c => c.high));
        const low = Math.min(...bars.map(c => c.low));
        const padding = Math.max((high - low) * .1, high * .00007);
        const priceBottom = bottom - 25;
        return {
            left, right, top, bottom, priceBottom, start, end,
            low: low - padding, high: high + padding,
            x: timestamp => left + (timestamp - start) * (right - left) / (end - start),
            y: value => top + (high + padding - value) * (priceBottom - top) / (high - low + 2 * padding),
        };
    }

    function drawMarket() {
        const bars = barsInRange();
        get('market-empty').hidden = bars.length > 0;
        get('market-csv').disabled = !bars.length;
        const chart = frame('market-chart');
        if (!chart || !bars.length) {
            get('market-inspect').textContent = '—';
            return;
        }
        const { ctx, width, height } = chart;
        const { left, right, top, bottom, priceBottom, start, end, low, high, x, y } = marketGeometry(width, height, bars);
        const horizontalTicks = width < 440 ? 4 : 6;
        for (let i = 0; i <= 5; i++) {
            const value = low + (high - low) * i / 5;
            const py = y(value);
            line(ctx, left, py, right, py, grid);
            ctx.fillText(price.format(value), right + 7, py + 4);
        }
        for (let i = 0; i <= horizontalTicks; i++) {
            const timestamp = start + (end - start) * i / horizontalTicks;
            const px = x(timestamp);
            line(ctx, px, top, px, bottom, grid);
            const label = time.format(timestamp);
            ctx.fillText(label, Math.max(left, px - ctx.measureText(label).width / 2), bottom + 16);
        }
        line(ctx, left, bottom, right, bottom, grid);
        const maxVolume = Math.max(1e-10, ...bars.map(c => c.volume));
        const candleWidth = Math.max(2, Math.min(13, (right - left) * 40_000 / (end - start)));
        for (const candle of bars) {
            if (!Number.isFinite(candle.open)) continue;
            const px = x(candle.close_ms);
            const color = candle.close >= candle.open ? '#42dec5' : '#fb827c';
            const volume = candle.volume / maxVolume * 25;
            ctx.fillStyle = color;
            ctx.globalAlpha = .3;
            ctx.fillRect(px - candleWidth / 2, bottom - volume, candleWidth, volume);
            ctx.globalAlpha = 1;
            line(ctx, px, y(candle.high), px, y(candle.low), color);
            ctx.fillRect(px - candleWidth / 2, Math.min(y(candle.open), y(candle.close)),
                candleWidth, Math.max(1, Math.abs(y(candle.open) - y(candle.close))));
        }
        const focus = bars[hover] || bars.at(-1);
        const focusY = Math.min(priceBottom, Math.max(top, y(focus.close)));
        ctx.setLineDash([3, 4]);
        line(ctx, left, focusY, right, focusY, '#42dec5');
        if (hover >= 0) line(ctx, x(focus.close_ms), top, x(focus.close_ms), bottom, axis);
        ctx.setLineDash([]);
        ctx.fillStyle = '#42dec5';
        ctx.fillRect(right + 3, focusY - 8, width - right - 4, 17);
        ctx.fillStyle = '#062825';
        ctx.fillText(price.format(focus.close), right + 7, focusY + 4);
        const detail = [['O', focus.open], ['H', focus.high], ['L', focus.low], ['C', focus.close]]
            .map(([label, value]) => `${label} ${Number.isFinite(value) ? price.format(value) : '—'}`).join('  ·  ');
        get('market-inspect').textContent = `${dateTime.format(focus.close_ms)}  ·  ${detail}`;
    }

    async function loadMarket(refresh = false) {
        const serial = ++marketSerial;
        const symbol = get('market-symbol');
        const exchange = get('market-exchange');
        const selection = refresh ? requestedMarket : { exchange: exchange.value, symbol: symbol.value.trim() };
        if (!selection?.symbol) return;
        requestedMarket = selection;
        if (!refresh) {
            market = null;
            hover = -1;
            drawMarket();
            get('market-empty').textContent = 'Loading market data…';
            get('market-provider').textContent = '';
            get('load-market').disabled = true;
        }
        try {
            const payload = await request('/api/market/candles?' + new URLSearchParams(selection));
            if (serial !== marketSerial) return;
            market = payload;
            requestedMarket = { exchange: payload.exchange, symbol: payload.symbol };
            if (!refresh && symbol.value.trim() === selection.symbol) symbol.value = payload.symbol;
            get('market-empty').textContent = 'No closed candles for this market';
            get('market-provider').textContent = `${labels[payload.exchange]} · ${payload.symbol} · 1m`;
            message('market-message', '');
            drawMarket();
        } catch (error) {
            if (serial !== marketSerial) return;
            get('market-empty').textContent = 'Market data unavailable';
            message('market-message', market?.candles?.length ? 'Refresh failed. Showing the last loaded data.' : error.message, true);
        } finally {
            if (serial === marketSerial) get('load-market').disabled = false;
        }
    }

    async function loadSymbols() {
        const exchange = get('market-exchange').value;
        const list = get('market-symbols');
        list.replaceChildren();
        try {
            symbolOptions[exchange] ??= await request('/api/market/symbols?' + new URLSearchParams({ exchange }));
            if (get('market-exchange').value !== exchange) return;
            const options = symbolOptions[exchange].map(symbol => {
                const option = document.createElement('option');
                option.value = symbol;
                return option;
            });
            list.replaceChildren(...options);
        } catch {
            // Direct symbol entry stays available during an exchange catalog outage.
        }
    }

    function drawEquity() {
        const portfolios = equity?.portfolios || [];
        const points = portfolios.flatMap(p => p.history || []);
        const legend = get('legend');
        legend.replaceChildren();
        get('equity-empty').hidden = points.length > 0;
        const plot = frame('chart');
        if (!plot || !points.length) return;
        const { ctx, width, height } = plot;
        const vals = points.map(p => p[1]), dates = points.map(p => p[0]);
        const floor = Math.min(...vals), ceil = Math.max(...vals), start = Math.min(...dates);
        const end = Math.max(...dates, start + 1);
        const pad = Math.max((ceil - floor) * .10, .1);
        const min = floor - pad, max = ceil + pad;
        const left = 66, right = width - 18, top = 11, bottom = height - 23;
        const x = t => left + (t - start) / (end - start) * (right - left);
        const y = n => top + (max - n) / (max - min) * (bottom - top);
        for (let i = 0; i <= 4; i++) {
            const val = min + (max - min) * i / 4;
            const py = y(val);
            line(ctx, left, py, right, py, grid);
            ctx.fillText(val.toFixed(2), 0, py + 4);
        }
        const divisions = width < 460 ? 3 : 7;
        for (let i = 0; i <= divisions; i++) {
            const timestamp = start + (end - start) * i / divisions;
            const px = x(timestamp), label = time.format(timestamp);
            line(ctx, px, top, px, bottom, grid);
            ctx.fillText(label, Math.min(px - 8, width - ctx.measureText(label).width), bottom + 16);
        }
        for (const portfolio of portfolios) {
            const color = colors[portfolio.name] || axis;
            const history = portfolio.history || [];
            if (history.length) {
                if (portfolio.name === 'Combined' && history.length > 1) {
                    const shade = ctx.createLinearGradient(0, top, 0, bottom);
                    shade.addColorStop(0, '#42dec530');
                    shade.addColorStop(1, '#42dec500');
                    ctx.fillStyle = shade;
                    ctx.beginPath();
                    ctx.moveTo(x(history[0][0]), bottom);
                    for (const [t, value] of history) ctx.lineTo(x(t), y(value));
                    ctx.lineTo(x(history.at(-1)[0]), bottom);
                    ctx.closePath();
                    ctx.fill();
                }
                ctx.strokeStyle = color;
                ctx.lineWidth = 1.65;
                ctx.beginPath();
                history.forEach(([t, v], i) => i ? ctx.lineTo(x(t), y(v)) : ctx.moveTo(x(t), y(v)));
                ctx.stroke();
                const [lastTime, lastEquity] = history.at(-1);
                ctx.fillStyle = color;
                ctx.beginPath();
                ctx.arc(x(lastTime), y(lastEquity), 2.5, 0, Math.PI * 2);
                ctx.fill();
            }
            const item = document.createElement('span'), swatch = document.createElement('i');
            swatch.className = 'swatch';
            swatch.style.backgroundColor = color;
            item.append(swatch, `${portfolio.name} · ${price.format(portfolio.equity)} USDT`);
            legend.append(item);
        }
    }

    function filteredRuns() {
        const terms = get('run-search').value.toLowerCase().trim().split(/\s+/).filter(Boolean);
        return runs.filter(run => {
            if (filter !== 'all' && run.active !== (filter === 'active')) return false;
            const query = [run.symbol, labels[run.exchange], run.id, run.active ? 'active' : 'inactive',
                run.started_ms ? runDate.format(run.started_ms) : ''].join(' ').toLowerCase();
            return terms.every(term => {
                if (term === 'active' || term === 'inactive') return run.active === (term === 'active');
                return query.includes(term);
            });
        });
    }

    function selectedRun() {
        return runs.find(run => run.id === selected);
    }

    function renderRuns() {
        const list = get('run-list');
        const currentFocus = document.activeElement?.dataset?.run;
        const matching = filteredRuns();
        const nodes = matching.map(run => {
            const row = document.createElement('button');
            row.className = 'run-row';
            row.type = 'button';
            row.dataset.active = run.active;
            row.dataset.run = run.id;
            row.setAttribute('aria-pressed', String(run.id === selected));
            row.title = run.id;
            const dot = document.createElement('span'), meta = document.createElement('span');
            dot.className = 'run-dot';
            dot.setAttribute('aria-hidden', 'true');
            meta.className = 'run-meta';
            const symbol = document.createElement('strong'), detail = document.createElement('small');
            symbol.textContent = run.symbol;
            detail.textContent = [labels[run.exchange], run.started_ms && runDate.format(run.started_ms)].filter(Boolean).join(' · ');
            meta.append(symbol, detail);
            const status = document.createElement('span');
            status.className = 'run-status';
            status.textContent = run.active ? 'Active' : 'Inactive';
            row.append(dot, meta, status);
            row.addEventListener('click', () => selectRun(run.id));
            return row;
        });
        list.replaceChildren(...nodes);
        if (currentFocus) nodes.find(n => n.dataset.run === currentFocus)?.focus();
        message('run-list-message', matching.length ? '' : runs.length ? 'No matching runs.' : 'No paper runs found.');
        renderRunActions();
    }

    function renderRunActions() {
        const run = selectedRun();
        get('selected-run').textContent = run ? `Selected · ${run.symbol}` : 'Select a run';
        for (const kind of ['csv', 'json', 'jsonl']) {
            const link = get('run-' + kind);
            const available = !!run && (kind === 'jsonl' ? !run.active && run.recording : run.active || run.checkpoint);
            link.hidden = !available;
            if (available) link.href = `/api/runs/${encodeURIComponent(run.id)}/export/${kind}`;
            else link.removeAttribute('href');
        }
        get('run-backtest').hidden = !run?.replay_ready;
        get('run-backtest').disabled = replayPending;
        get('backtest-export').hidden = !report;
        get('equity-source').textContent = run
            ? `${labels[run.exchange]} · ${run.symbol} · ${report ? 'Replay result' : run.active ? 'Active run' : 'Saved run'} · USDT`
            : 'Select a run to see its portfolio data.';
    }

    async function selectRun(id) {
        selected = id;
        equity = null;
        report = null;
        message('equity-message', '');
        get('equity-empty').textContent = 'Waiting for portfolio data';
        renderRuns();
        if (active?.session === id) {
            equity = active;
            drawEquity();
            return;
        }
        drawEquity();
        if (!selectedRun()?.checkpoint) {
            get('equity-empty').textContent = 'No saved portfolio data for this run';
            return;
        }
        try {
            const data = await request('/api/runs/' + encodeURIComponent(id));
            if (selected !== id || report) return;
            equity = data;
            get('equity-empty').textContent = 'No portfolio observations in this run';
            drawEquity();
        } catch (error) {
            if (selected === id) message('equity-message', error.message, true);
        }
    }

    async function refreshRuns(force = false) {
        if (listPending) {
            listRefresh ||= force;
            return;
        }
        listPending = true;
        try {
            const result = await request('/api/runs');
            const version = JSON.stringify(result);
            if (force || listFailed || version !== listVersion) {
                listFailed = false;
                listVersion = version;
                runs = result;
                if (followTarget && runs.some(run => run.id === followTarget)) {
                    const id = followTarget;
                    followTarget = undefined;
                    await selectRun(id);
                } else if (runs.length && !runs.some(run => run.id === selected)) {
                    await selectRun(runs[0].id);
                } else {
                    renderRuns();
                }
            }
        } catch (error) {
            listFailed = true;
            message('run-list-message', error.message, true);
        } finally {
            listPending = false;
            if (listRefresh) {
                listRefresh = false;
                refreshRuns(true);
            }
        }
    }

    async function replayRun() {
        const run = selectedRun();
        if (!run?.replay_ready || replayPending) return;
        replayPending = true;
        renderRunActions();
        message('equity-message', 'Replaying the recorded market events…');
        try {
            const result = await request(`/api/runs/${encodeURIComponent(run.id)}/backtest`, { method: 'POST' });
            if (selected !== run.id) return;
            report = result;
            equity = result.result;
            get('equity-empty').textContent = 'No portfolio observations in this recording';
            message('equity-message', `Replayed ${result.recording.events.toLocaleString()} events.`);
            drawEquity();
        } catch (error) {
            if (selected === run.id) message('equity-message', error.message, true);
        } finally {
            replayPending = false;
            renderRunActions();
        }
    }

    function update(snapshot) {
        const first = !active;
        const switched = active?.session !== snapshot.session;
        active = snapshot;
        if (first && !marketEdited && snapshot.exchange && snapshot.symbol) {
            get('market-exchange').value = snapshot.exchange;
            get('market-symbol').value = snapshot.symbol;
            if (!requestedMarket) loadMarket();
        }
        if (selected === active.session) {
            equity = active;
            drawEquity();
        }
        if (switched) refreshRuns(true);
    }

    function followRun(id) {
        selected = id;
        followTarget = id;
        filter = 'all';
        get('run-search').value = '';
        pressed('run-filters', get('run-filters').querySelector('[data-filter=all]'));
        refreshRuns(true);
    }

    function init() {
        get('market-form').addEventListener('submit', event => {
            event.preventDefault();
            marketEdited = true;
            loadMarket();
        });
        get('market-exchange').addEventListener('change', () => { marketEdited = true; loadSymbols(); });
        get('market-symbol').addEventListener('input', () => { marketEdited = true; });
        get('market-symbol').addEventListener('focus', loadSymbols);
        get('market-ranges').addEventListener('click', event => {
            const button = event.target.closest('button[data-range]');
            if (!button) return;
            range = Number(button.dataset.range);
            hover = -1;
            pressed('market-ranges', button);
            drawMarket();
        });
        const chart = get('market-chart');
        chart.addEventListener('pointermove', event => {
            const bars = barsInRange();
            if (!bars.length) return;
            const rect = chart.getBoundingClientRect();
            const { x } = marketGeometry(rect.width, rect.height, bars);
            const pos = event.clientX - rect.left;
            const next = bars.reduce((best, bar, i) =>
                Math.abs(x(bar.close_ms) - pos) < Math.abs(x(bars[best].close_ms) - pos) ? i : best, 0);
            if (next !== hover) {
                hover = next;
                drawMarket();
            }
        });
        chart.addEventListener('pointerleave', () => { hover = -1; drawMarket(); });
        chart.addEventListener('keydown', event => {
            if (!['ArrowLeft', 'ArrowRight'].includes(event.key)) return;
            const length = barsInRange().length;
            if (!length) return;
            event.preventDefault();
            const current = hover === -1 ? length - 1 : hover;
            hover = Math.max(0, Math.min(length - 1, current + (event.key === 'ArrowLeft' ? -1 : 1)));
            drawMarket();
        });
        get('market-csv').addEventListener('click', () => {
            if (!market) return;
            const rows = ['close_utc_ms,open,high,low,close,volume'];
            for (const c of barsInRange()) rows.push([c.close_ms, c.open, c.high, c.low, c.close, c.volume].join(','));
            download(`${market.exchange}-${market.symbol}-${range}m.csv`, 'text/csv', rows.join('\r\n') + '\r\n');
        });
        get('run-search').addEventListener('input', renderRuns);
        get('run-filters').addEventListener('click', event => {
            const button = event.target.closest('button[data-filter]');
            if (!button) return;
            filter = button.dataset.filter;
            pressed('run-filters', button);
            renderRuns();
        });
        get('run-backtest').addEventListener('click', replayRun);
        get('backtest-export').addEventListener('click', () => {
            if (report) download(`${selected}-backtest.json`, 'application/json', JSON.stringify(report, null, 2));
        });
        const resize = new ResizeObserver(() => { drawMarket(); drawEquity(); });
        resize.observe(get('market-chart').parentElement);
        resize.observe(get('chart').parentElement);
        refreshRuns();
        setInterval(() => refreshRuns(), 15000);
        setInterval(() => { if (!get('load-market').disabled) loadMarket(true); }, 45000);
    }

    return { init, update, followRun };
})();
