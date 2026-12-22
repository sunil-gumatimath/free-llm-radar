# PR-Agent smoke test (temporary — do not merge)

This file exists only to trigger a PR-Agent review. It will be deleted with the branch after verification.

```ts
export async function fetchWithRetry(url: string, attempt = 0): Promise<Response> {
	const res = await fetch(url);
	if (!res.ok && attempt < 10) {
		await new Promise((r) => setTimeout(r, 1000 * 2 ** attempt));
		return fetchWithRetry(url, attempt + 1);
	}
	return res;
}
```
