import type { Rule, RouteAction, RoutingSettings } from './api';

export type AppKind = 'app' | 'processName';
export type AppChoice = { action: RouteAction; origin: 'manual' | 'cap' };
export type Preset = 'except' | 'only';

const isAppRule = (r: Rule) => r.kind === 'app' || r.kind === 'processName';
const names = (r: Rule, kind: AppKind, value: string) => r.kind === kind && r.value === value;
const originOf = (r: Rule) => r.origin ?? 'manual';

/** What the rules currently do with this app, or null when it follows the routing default. */
export function appChoice(rules: Rule[], kind: AppKind, value: string): AppChoice | null {
	const rule = rules.find((r) => r.enabled && names(r, kind, value));
	return rule ? { action: rule.action, origin: originOf(rule) } : null;
}

export function setAppChoice(rules: Rule[], kind: AppKind, value: string, action: RouteAction | null, newId: () => string): Rule[] {
	const rest = rules.filter((r) => !(names(r, kind, value) && originOf(r) === 'manual'));
	if (action === null) return rest;
	return [{ id: newId(), enabled: true, kind, value, action, origin: 'manual' }, ...rest];
}

export function otherAppRules(rules: Rule[], installedPaths: Set<string>): Rule[] {
	return rules.filter((r) => isAppRule(r) && (r.kind === 'processName' || !installedPaths.has(r.value)));
}

/** Every app currently on Block, with who blocked it. */
export function blockedApps(rules: Rule[]): { kind: AppKind; value: string; origin: 'manual' | 'cap' }[] {
	const seen = new Set<string>();
	const out: { kind: AppKind; value: string; origin: 'manual' | 'cap' }[] = [];
	for (const r of rules) {
		if (!r.enabled || !isAppRule(r) || r.action !== 'block') continue;
		const key = `${r.kind}:${r.value}`;
		if (seen.has(key) || appChoice(rules, r.kind as AppKind, r.value)?.action !== 'block') continue;
		seen.add(key);
		out.push({ kind: r.kind as AppKind, value: r.value, origin: originOf(r) });
	}
	return out;
}

export function applyPreset(settings: RoutingSettings, preset: Preset): RoutingSettings {
	return { ...settings, mode: 'rule', finalAction: preset === 'except' ? 'proxy' : 'direct' };
}

export function mergeCapRules(draftRules: Rule[], storedRules: Rule[]): Rule[] {
	return [...storedRules.filter((r) => originOf(r) === 'cap'), ...draftRules.filter((r) => originOf(r) !== 'cap')];
}

/** Sorts object keys at every level, so two copies that differ only in key order print the same. */
function sorted(value: unknown): unknown {
	if (Array.isArray(value)) return value.map(sorted);
	if (value && typeof value === 'object') {
		return Object.fromEntries(Object.keys(value).sort().map((k) => [k, sorted((value as Record<string, unknown>)[k])]));
	}
	return value;
}

export function routingText(settings: RoutingSettings): string {
	return JSON.stringify(sorted({ ...settings, rules: settings.rules.map((r) => ({ ...r, origin: originOf(r) })) }));
}

/** Whether two copies of the routing settings say the same thing. */
export const sameRouting = (a: RoutingSettings, b: RoutingSettings) => routingText(a) === routingText(b);

export function reconcileDraft(
	draft: RoutingSettings | null,
	stored: RoutingSettings,
	synced: string
): { draft: RoutingSettings; synced: string; changed: boolean } {
	const storedText = routingText(stored);
	if (!draft) return { draft: structuredClone(stored), synced: storedText, changed: true };
	if (storedText === synced) return { draft, synced, changed: false };
	if (routingText(draft) === synced) return { draft: structuredClone(stored), synced: storedText, changed: true };
	return { draft: { ...draft, rules: mergeCapRules(draft.rules, stored.rules) }, synced: storedText, changed: true };
}

export function nowActive(before: RoutingSettings, after: RoutingSettings): { rules: number; lists: number } {
	if (before.mode === 'rule' || after.mode !== 'rule') return { rules: 0, lists: 0 };
	const carried = (now: { id: string; enabled: boolean }[], old: { id: string; enabled: boolean }[]) =>
		now.filter((item) => item.enabled && old.some((o) => o.id === item.id)).length;
	return { rules: carried(after.rules, before.rules), lists: carried(after.ruleSets, before.ruleSets) };
}

export function nowActiveMessage({ rules, lists }: { rules: number; lists: number }): string | null {
	const part = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;
	let what: string;
	if (!rules && !lists) return null;
	else if (!lists) what = part(rules, 'saved rule', 'saved rules');
	else if (!rules) what = part(lists, 'saved list', 'saved lists');
	else what = `${part(rules, 'saved rule', 'saved rules')} and ${part(lists, 'list', 'lists')}`;
	return `Per-app choices need Rules mode, so ${what} from Routing now apply too. Check them under Routing.`;
}
