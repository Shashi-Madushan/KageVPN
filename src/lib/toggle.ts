export async function saveToggle(event: Event, save: (on: boolean) => Promise<boolean>): Promise<void> {
	const box = event.currentTarget as HTMLInputElement;
	const on = box.checked;
	if (!(await save(on))) box.checked = !on;
}
