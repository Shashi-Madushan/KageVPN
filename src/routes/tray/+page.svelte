<script lang="ts">
	import { platform } from '$lib/platform.svelte';
	import { onMount } from 'svelte';
	import { getCurrentWindow, LogicalSize } from '@tauri-apps/api/window';
	import { api } from '$lib/api';
	import { app } from '$lib/app.svelte';
	import { formatBytes, formatDuration, formatRate, latencyLabel, latencyTone, planSummary, profileFlag } from '$lib/format';
	import Icon from '$lib/components/Icon.svelte';
	import Mascot from '$lib/components/Mascot.svelte';
	import { usage } from '$lib/usage.svelte';
	import PrivacyToggle from '$lib/components/PrivacyToggle.svelte';
	import { privacyKey } from '$lib/privacy.svelte';
	import Sensitive from '$lib/components/Sensitive.svelte';
	import Select from '$lib/components/Select.svelte';
	import Segmented from '$lib/components/Segmented.svelte';
	import Sparkline from '$lib/components/Sparkline.svelte';
	import Skeleton from '$lib/components/Skeleton.svelte';

	const WIDTH = 272;
	const modes = $derived(
		[
			{ value: 'tun' as const, label: 'Full System' },
			{ value: 'proxy' as const, label: 'Proxy Only' }
		].filter((m) => m.value !== 'tun' || platform.info.tun)
	);
	const isConnecting = $derived(app.status.state === 'connecting');
	const tone = $derived(
		app.disconnecting ? 'checking' : app.tunnelDown ? 'down' : app.verifying || isConnecting ? 'checking' : app.protectedNow ? 'ok' : 'off'
	);
	const mood = $derived(tone === 'ok' ? 'happy' : tone === 'down' ? 'worried' : tone === 'checking' || isConnecting ? 'busy' : 'sleep');
	const via = $derived(app.connected ? 'tunnel' : 'server');
	const check = $derived(
		app.check && app.checkVia === via ? app.check : app.connected && app.delayMs !== null ? { ms: app.delayMs } : undefined
	);
	const pinging = $derived(!!check && 'pending' in check);

	let now = $state(Math.floor(Date.now() / 1000));
	let popover: HTMLDivElement;

	/** The window follows the content, so the popover never shows an empty band or clips. */
	function fitWindow() {
		const height = Math.ceil(popover.getBoundingClientRect().height);
		if (height && Math.abs(height - window.innerHeight) > 1) {
			getCurrentWindow().setSize(new LogicalSize(WIDTH, height)).catch(() => {});
		}
	}

	onMount(() => {
		app.init().then(() => setTimeout(() => usage.loadToday(), 0));
		const timer = setInterval(() => (now = Math.floor(Date.now() / 1000)), 1000);

		const handleKey = (e: KeyboardEvent) => {
			if (e.key === 'Escape') api.hideTray();
		};
		window.addEventListener('keydown', handleKey);
		const observer = new ResizeObserver(fitWindow);
		observer.observe(popover);

		return () => {
			clearInterval(timer);
			window.removeEventListener('keydown', handleKey);
			observer.disconnect();
		};
	});

	const serverValue = $derived(app.auto.enabled ? 'auto' : (app.activeId ?? ''));
	/** " · 42 ms" once a server has been timed, so the list shows which one is quick. */
	function latencyNote(id: string): string {
		const found = app.latency[id];
		return found && 'ms' in found ? ` · ${found.ms} ms` : '';
	}
	const serverOptions = $derived([
		...(app.profiles.length > 1 ? [{ value: 'auto', label: 'Auto (fastest server)', icon: '↯' }] : []),
		...app.profiles.map((p) => ({ value: p.id, label: p.name.replace(/^\p{RI}{2}\s*/u, '') + latencyNote(p.id), icon: profileFlag(p.name, p.server) }))
	]);

	const statusText = $derived(
		app.disconnecting ? 'Disconnecting…' : app.tunnelDown ? 'No internet' : app.verifying ? 'Checking…' : app.protectedNow ? 'Protected' : isConnecting ? 'Connecting…' : 'Not connected'
	);
	const sub = $derived(
		app.disconnecting
			? 'Closing the tunnel…'
			: app.tunnelDown
				? (app.status.reason?.message ?? 'Traffic is not getting through the tunnel.')
				: isConnecting
					? 'Establishing secure tunnel…'
					: !app.profiles.length
						? 'Add a server to get started'
						: null
	);
	const actionLabel = $derived(app.disconnecting ? 'Disconnecting…' : app.busy ? 'Cancel' : app.connected ? 'Disconnect' : 'Connect');
	const actionTitle = $derived(app.disconnecting ? 'Disconnecting from VPN…' : app.busy ? 'Cancel connecting' : app.connected ? 'Disconnect from VPN' : 'Connect to VPN');
	const elapsed = $derived(app.status.since ? formatDuration(Math.max(0, now - app.status.since)) : null);
	/** What the active server's provider reports: data left and days left, when it reports either. */
	const plan = $derived.by(() => {
		const subId = app.auto.enabled ? null : app.activeProfile?.subscriptionId;
		const info = app.subscriptions.find((s) => s.id === subId)?.userInfo;
		return info ? planSummary(info, now) : null;
	});
</script>

<div class="popover" bind:this={popover}>
	<header class="topbar">
		<span class="brand">{app.info.name || 'Kage VPN'}</span>
		<button class="icon-btn close" onclick={() => api.hideTray()} aria-label="Close" title="Close (Esc)">
			<svg width="10" height="10" viewBox="0 0 10 10" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" aria-hidden="true"><path d="M1.5 1.5l7 7M8.5 1.5l-7 7" /></svg>
		</button>
	</header>

	{#if !app.loaded}
		<div class="skeleton" aria-hidden="true">
			<Skeleton height="108px" radius="12px" />
			<Skeleton height="36px" radius="10px" />
			<Skeleton height="36px" radius="12px" />
			<Skeleton height="132px" radius="12px" />
			<Skeleton height="34px" radius="10px" />
		</div>
	{:else}
		<section class="card hero {tone}" aria-label="VPN status">
			<div class="hero-top">
				<div class="mascot-wrap {tone}" aria-hidden="true">
					<Mascot {mood} size={52} />
				</div>
				<div class="hero-meta">
					<div class="status-group">
						<span class="dot {tone}" class:pulse={isConnecting || app.verifying || app.disconnecting} aria-hidden="true"></span>
						<h1 class="status-title {tone}">{statusText}</h1>
					</div>
					{#if app.activeProfile || app.auto.enabled}
						<button
							class="ping {latencyTone(check)}"
							onclick={() => app.checkServer()}
							disabled={pinging || !app.activeProfile}
							title={app.connected ? 'Check that traffic flows through the tunnel' : 'Check that the server answers'}
						>
							<Icon name="bolt" size={12} /><span class="tabular">{check ? (pinging ? 'Pinging…' : latencyLabel(check)) : 'Test latency'}</span>
						</button>
					{/if}
				</div>
			</div>

			{#if sub}
				<p class="sub">{sub}</p>
			{/if}

			{#if app.profiles.length}
				<button
					class="power-btn {tone}"
					class:connected={app.connected && !app.tunnelDown && !app.disconnecting}
					disabled={app.disconnecting || (!app.busy && !app.activeProfile)}
					onclick={() => app.toggle()}
					aria-label={actionTitle}
					title={actionTitle}
					aria-busy={isConnecting || app.disconnecting}
				>
					{#if isConnecting}
						<span class="spinner" aria-hidden="true"></span>
					{:else}
						<svg class="power-icon" width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
							<path d="M12 2v10" />
							<path d="M18.4 6.6a9 9 0 1 1-12.8 0" />
						</svg>
					{/if}
					<span>{actionLabel}</span>
				</button>
			{/if}
		</section>

		{#if app.profiles.length}
			{#snippet serverPicker()}
				<Select grow value={serverValue} options={serverOptions} label="Server" placeholder="No servers" onchange={(choice) => app.chooseServer(choice)} />
			{/snippet}
			{#if app.connected || !app.locked}
				<div class="pick" title={app.connected ? 'Switch server without disconnecting' : undefined}>{@render serverPicker()}</div>
			{/if}

			<section class="card info" aria-label="Connection">
				<span class="elapsed tabular" title="Time connected">{elapsed && app.connected ? elapsed : '--:--:--'}</span>
				<span class="ip" title="Exit IP">
					{#if !app.connected}
						<span class="none">Not connected</span>
					{:else if app.exitIp}
						<span class="ip-text"><Sensitive id={privacyKey.exitIp}><span class="mono tabular">{app.exitIp}</span></Sensitive></span>
						<PrivacyToggle id={privacyKey.exitIp} label="IP address" />
					{:else if app.tunnelDown}
						<span class="none">No IP</span>
					{:else}
						<Skeleton width="84px" height="14px" />
					{/if}
				</span>
			</section>

			<section class="card usage" aria-label="Data usage">
				<div class="head">
					<h2 class="title">Data usage</h2>
					<span class="today tabular" title="Total used today">Today: {#if usage.todayLoading}…{:else}{usage.today ? formatBytes(usage.today.up + usage.today.down) : '—'}{/if}</span>
				</div>
				<div class="speeds">
					<strong class="rate down tabular" title="Download">↓ {formatRate(app.traffic.down)}</strong>
					<strong class="rate up tabular" title="Upload">↑ {formatRate(app.traffic.up)}</strong>
				</div>
				{#if plan}<p class="plan" class:low={plan.low} title="What your provider reports for this server's subscription">{plan.text}</p>{/if}
				<div class="graph">
					<Sparkline samples={app.history} height={52} fill />
				</div>
			</section>

			<div class="mode" title={app.connected ? 'Disconnect to change mode' : undefined}>
				{#if modes.length > 1}<Segmented options={modes} value={app.mode} label="Mode" disabled={app.locked} onchange={(m) => app.setMode(m)} />{/if}
			</div>
			{#if app.busy}<p class="lock">Disconnect to change server or mode</p>{/if}
		{:else}
			<button class="btn primary add" onclick={() => api.openMainWindow()}>Add a server…</button>
		{/if}
	{/if}

	<footer>
		<button class="foot-btn" onclick={() => api.openMainWindow()}>Open {app.info.name}</button>
		<button class="foot-btn quit" onclick={() => app.quit()}>Quit</button>
	</footer>
</div>

<style>
	:global(body) {
		background: transparent;
	}
	:global(:root[data-os='windows'] body) {
		background: var(--win-bg);
	}
	.popover {
		position: relative;
		display: flex;
		flex-direction: column;
		gap: 8px;
		padding: 8px 10px 4px;
		background: color-mix(in srgb, var(--surface-strong) 92%, transparent);
		backdrop-filter: blur(24px);
		-webkit-backdrop-filter: blur(24px);
		border: 1px solid var(--hairline);
		border-radius: 12px;
		overflow: hidden;
		box-sizing: border-box;
	}
	:global(:root[data-os='windows']) .popover {
		border-radius: 0;
		background: var(--surface-strong);
		backdrop-filter: none;
		-webkit-backdrop-filter: none;
	}
	.topbar {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 8px;
		padding: 0 2px;
	}
	.brand {
		font-size: 11px;
		font-weight: 700;
		letter-spacing: 0.06em;
		text-transform: uppercase;
		color: var(--fg-muted);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.icon-btn {
		width: 22px;
		height: 22px;
		display: grid;
		place-items: center;
		border: 0;
		border-radius: 50%;
		background: none;
		color: var(--fg-muted);
		font-size: 12px;
		transition: background 0.14s, color 0.14s;
	}
	.icon-btn:hover {
		background: var(--hairline);
		color: var(--fg);
	}
	.icon-btn:focus-visible {
		outline: 2px solid var(--accent);
		outline-offset: 1px;
	}
	.popover > :global(*) {
		flex-shrink: 0;
	}
	.skeleton {
		display: grid;
		gap: 8px;
	}
	.hero {
		--tone: var(--fg-muted);
		display: flex;
		flex-direction: column;
		gap: 8px;
		padding: 10px;
		transition: background 0.2s, border-color 0.2s;
	}
	.hero.ok {
		--tone: var(--ok);
		background: color-mix(in srgb, var(--ok) 8%, var(--surface));
		border-color: color-mix(in srgb, var(--ok) 28%, var(--hairline));
	}
	.hero.checking {
		--tone: var(--warn);
		background: color-mix(in srgb, var(--warn) 8%, var(--surface));
		border-color: color-mix(in srgb, var(--warn) 28%, var(--hairline));
	}
	.hero.down {
		--tone: var(--danger);
		background: color-mix(in srgb, var(--danger) 8%, var(--surface));
		border-color: color-mix(in srgb, var(--danger) 28%, var(--hairline));
	}
	.hero-top {
		display: flex;
		align-items: center;
		gap: 10px;
	}
	.mascot-wrap {
		flex: none;
		display: grid;
		place-items: center;
		width: 54px;
		height: 54px;
		border-radius: 14px;
		background: radial-gradient(closest-side, color-mix(in srgb, var(--tone) 18%, transparent), transparent);
	}
	.hero-meta {
		display: flex;
		flex-direction: column;
		align-items: flex-start;
		gap: 5px;
		min-width: 0;
		flex: 1;
	}
	.status-group {
		display: flex;
		align-items: center;
		gap: 7px;
		min-width: 0;
		max-width: 100%;
	}
	.dot {
		flex: none;
		width: 8px;
		height: 8px;
		border-radius: 50%;
		background: var(--fg-muted);
		transition: background 0.2s, box-shadow 0.2s;
	}
	.dot.ok {
		background: var(--ok);
		box-shadow: 0 0 0 3px color-mix(in srgb, var(--ok) 22%, transparent);
	}
	.dot.checking {
		background: var(--warn);
		box-shadow: 0 0 0 3px color-mix(in srgb, var(--warn) 22%, transparent);
	}
	.dot.down {
		background: var(--danger);
		box-shadow: 0 0 0 3px color-mix(in srgb, var(--danger) 22%, transparent);
	}
	.dot.pulse {
		animation: dot-pulse 1.3s ease-in-out infinite;
	}
	.status-title {
		margin: 0;
		font-size: 13.5px;
		font-weight: 700;
		letter-spacing: -0.01em;
		color: var(--fg);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.status-title.ok {
		color: var(--ok-text);
	}
	.status-title.checking {
		color: var(--warn);
	}
	.status-title.down {
		color: var(--danger);
	}
	.sub {
		margin: -3px 0 0;
		max-width: 100%;
		font-size: 11.5px;
		line-height: 1.35;
		color: var(--fg-muted);
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.ping {
		--c: var(--fg-muted);
		flex: none;
		display: inline-flex;
		align-items: center;
		gap: 4px;
		min-height: 22px;
		padding: 0 8px;
		border: 1px solid color-mix(in srgb, var(--c) 32%, transparent);
		border-radius: 999px;
		background: color-mix(in srgb, var(--c) 10%, transparent);
		color: var(--c);
		font-size: 11px;
		font-weight: 700;
		transition: background 0.14s, border-color 0.14s;
	}
	.ping.ok {
		--c: var(--ok-text);
	}
	.ping.warn {
		--c: var(--warn);
	}
	.ping.bad {
		--c: var(--danger);
	}
	.ping:hover:not(:disabled) {
		background: color-mix(in srgb, var(--c) 18%, transparent);
	}
	.power-btn {
		display: flex;
		align-items: center;
		justify-content: center;
		gap: 7px;
		width: 100%;
		height: 36px;
		padding: 0 12px;
		border: 1px solid transparent;
		border-radius: 9px;
		background: var(--accent);
		color: #fff;
		font-size: 13px;
		font-weight: 600;
		letter-spacing: -0.01em;
		transition: background 0.15s, border-color 0.15s, color 0.15s, transform 0.1s;
	}
	.power-btn:hover:not(:disabled) {
		filter: brightness(1.06);
	}
	.power-btn:active:not(:disabled) {
		transform: scale(0.985);
	}
	.power-btn.connected {
		background: var(--surface-strong);
		border-color: color-mix(in srgb, var(--ok) 32%, var(--hairline));
		color: var(--fg);
	}
	.power-btn.connected:hover:not(:disabled) {
		filter: none;
		background: color-mix(in srgb, var(--danger) 12%, var(--surface-strong));
		border-color: color-mix(in srgb, var(--danger) 40%, transparent);
		color: var(--danger);
	}
	.power-btn.checking {
		background: color-mix(in srgb, var(--warn) 16%, var(--surface-strong));
		border-color: color-mix(in srgb, var(--warn) 38%, transparent);
		color: var(--warn);
	}
	.power-btn.checking:hover:not(:disabled) {
		filter: none;
		background: color-mix(in srgb, var(--warn) 24%, var(--surface-strong));
	}
	.power-btn.down {
		background: color-mix(in srgb, var(--danger) 14%, var(--surface-strong));
		border-color: color-mix(in srgb, var(--danger) 38%, transparent);
		color: var(--danger);
	}
	.power-btn.down:hover:not(:disabled) {
		filter: none;
		background: color-mix(in srgb, var(--danger) 22%, var(--surface-strong));
	}
	.power-icon {
		flex: none;
	}
	.spinner {
		width: 13px;
		height: 13px;
		border-radius: 50%;
		border: 2px solid color-mix(in srgb, currentColor 28%, transparent);
		border-top-color: currentColor;
		animation: spin 0.75s linear infinite;
	}
	@keyframes spin {
		to {
			transform: rotate(360deg);
		}
	}
	@keyframes dot-pulse {
		50% {
			opacity: 0.4;
			transform: scale(0.88);
		}
	}
	.pick {
		display: flex;
	}
	.card {
		border: 1px solid var(--hairline);
		border-radius: 12px;
		background: var(--surface);
	}
	.info {
		display: grid;
		grid-template-columns: auto minmax(0, 1fr);
		align-items: center;
		min-height: 34px;
	}
	.elapsed {
		padding: 0 10px;
		border-right: 1px solid var(--hairline);
		line-height: 34px;
		font-size: 12px;
		font-weight: 600;
		color: var(--fg);
	}
	.ip {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 6px;
		min-width: 0;
		padding: 0 6px 0 10px;
		font-size: 12px;
		color: var(--fg);
		user-select: text;
	}
	.ip .none {
		color: var(--fg-muted);
	}
	.ip-text {
		min-width: 0;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.usage {
		display: flex;
		flex-direction: column;
		gap: 6px;
		padding: 8px 10px;
	}
	.head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: 6px;
	}
	.title {
		margin: 0;
		font-size: 10px;
		font-weight: 700;
		letter-spacing: 0.1em;
		text-transform: uppercase;
		color: var(--fg);
	}
	.speeds {
		display: grid;
		grid-template-columns: 1fr 1fr;
		gap: 6px;
		white-space: nowrap;
	}
	.rate {
		font-size: 13px;
		font-weight: 700;
	}
	.today {
		flex: none;
		padding: 2px 8px;
		border-radius: 999px;
		background: var(--accent);
		color: #fff;
		font-size: 11px;
		font-weight: 700;
	}
	.plan {
		margin: 0;
		text-align: center;
		font-size: 11px;
		color: var(--fg-muted);
		white-space: nowrap;
		overflow: hidden;
		text-overflow: ellipsis;
	}
	.plan.low {
		color: var(--warn);
		font-weight: 600;
	}
	.down {
		color: var(--down);
	}
	.up {
		color: var(--up);
	}
	.graph {
		position: relative;
		width: 100%;
		height: 52px;
	}
	.graph :global(svg) {
		position: absolute;
		inset: 0;
		width: 100%;
		height: 100%;
	}
	.mode {
		font-size: 12px;
	}
	.lock {
		margin: -2px 0 0;
		font-size: 11px;
		color: var(--fg-muted);
		text-align: center;
	}
	.add {
		min-height: 34px;
	}
	footer {
		display: flex;
		justify-content: space-between;
		border-top: 1px solid var(--hairline);
		padding-top: 4px;
	}
	.foot-btn {
		min-height: 24px;
		border: 0;
		background: none;
		padding: 3px 8px;
		border-radius: 6px;
		color: var(--accent);
		font-size: 12px;
	}
	.foot-btn:hover {
		background: var(--hairline);
	}
	.foot-btn.quit {
		color: var(--fg-muted);
	}
	.foot-btn.quit:hover {
		color: var(--danger);
	}
</style>
