import { api, type RuleSetsStatus } from './api';

class RuleLists {
	status = $state<RuleSetsStatus | null>(null);

	async reload() {
		this.status = await api.ruleSetsStatus().catch(() => null);
	}

	present(tag: string): boolean | null {
		const item = this.status?.lists.find((l) => l.tag === tag);
		return item ? item.present : null;
	}
}

export const ruleLists = new RuleLists();
