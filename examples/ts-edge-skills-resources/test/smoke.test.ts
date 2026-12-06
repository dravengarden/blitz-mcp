import assert from "node:assert/strict";
import { test } from "node:test";
import { connectHttp, PROTOCOL_VERSION, resourceUri } from "blitz-mcp";
import {
  aiCatalogSchema,
  fetchServerCard,
  registryServerSchema,
  SERVER_CARD_MEDIA_TYPE,
} from "blitz-mcp/discovery";
import { UriTemplate } from "blitz-mcp/resources";
import { SKILLS_EXTENSION, VerifiedSkills } from "blitz-mcp/skills";
import { startLocal } from "../src/local.js";
import manifest from "../server.json" with { type: "json" };

test(
  "real edge HTTP host: discover, verified skills, templates and cache hints",
  { timeout: 15_000 },
  async () => {
    const local = await startLocal();
    try {
      const registry = registryServerSchema.parse(manifest);
      const card = await fetchServerCard(local.endpoint);
      assert.equal(card.name, registry.name);
      assert.equal(card.remotes[0]?.url, registry.remotes?.[0]?.url);
      assert.deepEqual(card.remotes[0]?.supportedProtocolVersions, [PROTOCOL_VERSION]);
      const cardResponse = await fetch(new URL("/mcp/server-card", local.endpoint));
      assert.equal(cardResponse.headers.get("content-type"), SERVER_CARD_MEDIA_TYPE);
      await cardResponse.arrayBuffer();
      const catalog = await fetch(new URL("/.well-known/ai-catalog.json", local.endpoint));
      assert.ok(catalog.ok);
      assert.deepEqual(aiCatalogSchema.parse(await catalog.json()).entries[0]?.data, card);
      const registryResponse = await fetch(new URL("/server.json", local.endpoint));
      assert.deepEqual(registryServerSchema.parse(await registryResponse.json()), registry);
      const client = await connectHttp(
        local.endpoint,
        { name: "edge-smoke", version: "0.1.0" },
        {
          capabilities: { extensions: { [SKILLS_EXTENSION]: {} } },
        },
      );
      try {
        assert.equal(client.getNegotiatedProtocolVersion(), PROTOCOL_VERSION);
        assert.deepEqual(
          (await client.listTools()).tools.map((tool) => tool.name),
          ["region_status"],
        );
        const skills = new VerifiedSkills(client);
        const entries = await skills.list();
        assert.equal(entries.length, 1);
        const first = entries[0];
        assert.ok(first);
        const skill = await skills.get(first.uri);
        assert.equal(skill.frontmatter.name, "region-status");
        const verified = await skills.read(skill);
        assert.ok(verified.verified);
        assert.match(verified.text ?? "", /Regional status/u);
        assert.match(
          new TextDecoder().decode(
            (await skills.read(skill, resourceUri("skill://region-status/references/units.md")))
              .bytes,
          ),
          /seconds/u,
        );
        assert.ok(
          (await skills.readDirectory(resourceUri("skill://region-status"))).some(
            (entry) => entry.name === "references",
          ),
        );

        const result = await client.callTool({
          name: "region_status",
          arguments: { region: "north" },
        });
        assert.ok(!result.isError);
        assert.deepEqual(result.structuredContent, {
          region: "north",
          status: "normal",
          bulletinUri: "mem://edge/regions/north?units=minutes",
        });
        const templates = await client.listResourceTemplates();
        const pattern = "mem://edge/regions/{region}{?units}";
        assert.ok(templates.resourceTemplates.some((entry) => entry.uriTemplate === pattern));
        const template = new UriTemplate(pattern);
        const page = await client.readResource({
          uri: template.expand({ region: "south", units: "seconds" }),
        });
        assert.equal(page.ttlMs, 60_000);
        assert.equal(page.cacheScope, "public");
        assert.equal(page.contents[0]?.uri, "mem://edge/regions/south?units=seconds");
        const contents = page.contents[0];
        assert.ok(contents && "text" in contents && typeof contents.text === "string");
        assert.deepEqual(JSON.parse(contents.text), {
          region: "south",
          status: "delayed",
          delay: 420,
          units: "seconds",
          synthetic: true,
        });
        const index = await client.readResource({ uri: "mem://edge/index" });
        assert.equal(index.ttlMs, 60_000);
        assert.equal(index.cacheScope, "public");
        const policy = await client.readResource({ uri: "mem://edge/request-policy" });
        assert.equal(policy.ttlMs, 0);
        assert.equal(policy.cacheScope, "private");
        await assert.rejects(client.readResource({ uri: template.expand({ region: "unknown" }) }));
      } finally {
        await client.close();
      }
      const denied = await fetch(local.endpoint, {
        headers: { origin: "https://other.example.test" },
      });
      assert.equal(denied.status, 403);
      await denied.arrayBuffer();
    } finally {
      await local.close();
    }
  },
);
