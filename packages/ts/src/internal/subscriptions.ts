import type { SubscriptionFilter } from "@modelcontextprotocol/server";

export const listFilters = {
  toolsListChanged: "notifications/tools/list_changed",
  promptsListChanged: "notifications/prompts/list_changed",
  resourcesListChanged: "notifications/resources/list_changed",
} as const;

export function intersectSubscriptions(
  requested: SubscriptionFilter,
  supported: SubscriptionFilter,
): SubscriptionFilter {
  const accepted: SubscriptionFilter = {};
  for (const key of Object.keys(listFilters) as (keyof typeof listFilters)[]) {
    if (requested[key] === true && supported[key] === true) accepted[key] = true;
  }
  const resources = [...new Set(requested.resourceSubscriptions ?? [])].filter(
    (uri) => supported.resourceSubscriptions?.includes(uri) === true,
  );
  if (resources.length > 0) accepted.resourceSubscriptions = resources;
  return accepted;
}
