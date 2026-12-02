package blitz_test

import (
	"context"
	"encoding/base64"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"os"
	"path/filepath"
	"testing"

	"github.com/dravengarden/blitz-mcp/sdk/go/client"
	"github.com/dravengarden/blitz-mcp/sdk/go/frame"
	"github.com/dravengarden/blitz-mcp/sdk/go/ingress"
	"github.com/dravengarden/blitz-mcp/sdk/go/writes"
)

func TestEncodingVectorsV1(t *testing.T) {
	rawDoc, err := os.ReadFile(filepath.Join("..", "..", "spec", "vectors", "encoding", "v1.json"))
	if err != nil {
		t.Fatalf("read encoding vectors: %v", err)
	}
	var doc struct {
		Numeric map[string]string `json:"numeric"`
		Vectors []struct {
			ID        string `json:"id"`
			Operation string `json:"operation"`
			Raw       string `json:"raw"`
			RawBase64 string `json:"raw_base64"`
			Expect    string `json:"expect"`
			Canonical string `json:"canonical"`
			Digest    string `json:"digest"`
			Reason    string `json:"reason"`
		} `json:"vectors"`
	}
	if err := json.Unmarshal(rawDoc, &doc); err != nil {
		t.Fatalf("parse encoding vectors: %v", err)
	}
	for _, vec := range doc.Vectors {
		var raw []byte
		if vec.RawBase64 != "" {
			raw, err = base64.StdEncoding.DecodeString(vec.RawBase64)
			if err != nil {
				t.Fatalf("decode base64 %s: %v", vec.ID, err)
			}
		} else {
			raw = []byte(vec.Raw)
		}
		if vec.Expect == "accept" {
			canon, err := ingress.Ingest(raw, doc.Numeric)
			if err != nil {
				t.Fatalf("vector %s expected accept, got %v", vec.ID, err)
			}
			gotCanon, err := ingress.JCS(canon)
			if err != nil {
				t.Fatalf("jcs %s: %v", vec.ID, err)
			}
			if gotCanon != vec.Canonical {
				t.Fatalf("vector %s canonical mismatch: got %q want %q", vec.ID, gotCanon, vec.Canonical)
			}
			gotDigest, err := ingress.Digest(vec.Operation, canon, nil)
			if err != nil {
				t.Fatalf("digest %s: %v", vec.ID, err)
			}
			if gotDigest != vec.Digest {
				t.Fatalf("vector %s digest mismatch: got %q want %q", vec.ID, gotDigest, vec.Digest)
			}
		} else {
			_, err := ingress.Ingest(raw, doc.Numeric)
			re, ok := err.(*ingress.RejectError)
			if !ok {
				t.Fatalf("vector %s expected RejectError(%s), got %v", vec.ID, vec.Reason, err)
			}
			if re.Code != vec.Reason {
				t.Fatalf("vector %s reason mismatch: got %q want %q", vec.ID, re.Code, vec.Reason)
			}
		}
	}
}

func TestFrameChannel(t *testing.T) {
	hostSecret := []byte("host-secret")
	sandboxSecret := []byte("sandbox-secret")
	ch := frame.NewChannel(1, hostSecret, sandboxSecret, 2)
	callID, ref := ch.Open()
	if ref != frame.RefusalNone {
		t.Fatalf("open refused: %s", ref)
	}
	for seq := uint64(0); seq < 3; seq++ {
		raw := []byte("chunk")
		ev, ref := ch.Deliver(frame.Frame{
			Generation: 1,
			Role:       frame.RoleHost,
			Body:       frame.Body{Type: "chunk", Call: callID, Seq: seq, Data: []byte{byte(seq + 1)}},
		}, raw, frame.MAC(hostSecret, raw))
		if ref != frame.RefusalNone || ev.Type != "accepted" {
			t.Fatalf("chunk %d failed: ev=%+v ref=%s", seq, ev, ref)
		}
	}
	endRaw := []byte("end")
	ev, ref := ch.Deliver(frame.Frame{
		Generation: 1,
		Role:       frame.RoleHost,
		Body:       frame.Body{Type: "end", Call: callID, Count: 3},
	}, endRaw, frame.MAC(hostSecret, endRaw))
	if ref != frame.RefusalNone || ev.Type != "released" || len(ev.Data) != 3 {
		t.Fatalf("end failed: ev=%+v ref=%s", ev, ref)
	}
	if _, ref := ch.Deliver(frame.Frame{
		Generation: 1,
		Role:       frame.RoleHost,
		Body:       frame.Body{Type: "end", Call: callID, Count: 3},
	}, endRaw, frame.MAC(hostSecret, endRaw)); ref != frame.RefusalLate || ch.Recorded != 1 {
		t.Fatalf("expected late+recorded=1, got ref=%s recorded=%d", ref, ch.Recorded)
	}
	if _, ref := ch.Deliver(frame.Frame{
		Generation: 1,
		Role:       frame.RoleHost,
		Body:       frame.Body{Type: "end", Call: callID, Count: 3},
	}, endRaw, frame.MAC(sandboxSecret, endRaw)); ref != frame.RefusalBadAuth {
		t.Fatalf("expected bad_auth, got %s", ref)
	}
	if _, ref := frame.CheckLength(frame.MaxFrameBytes + 1); ref != frame.RefusalOversize {
		t.Fatalf("expected oversize, got %s", ref)
	}
}

func TestWritesAndReceipts(t *testing.T) {
	if _, err := writes.ParseOperationID("op:2026-12-02_01.a"); err != nil {
		t.Fatalf("valid op id failed: %v", err)
	}
	if _, err := writes.ParseOperationID(""); err == nil {
		t.Fatal("empty op id should fail")
	}
	if _, err := writes.ValidateDomain("orders"); err != nil {
		t.Fatalf("valid domain failed: %v", err)
	}
	if _, err := writes.ValidateDomain("Orders"); err == nil {
		t.Fatal("uppercase domain should fail")
	}
	fp1 := writes.OperationFingerprint("sess-1", "orders", "action", "orders.cancel", []byte(`{"id":"1"}`))
	fp2 := writes.OperationFingerprint("sess-1", "orders", "action", "orders.cancel", []byte(`{"id":"2"}`))
	if fp1 == fp2 {
		t.Fatal("distinct payloads must produce distinct fingerprints")
	}
	store := writes.NewMemoryReceiptStore()
	if got := store.Get("sess-1", "orders", "op-1"); got.Status != writes.StatusUnknown {
		t.Fatalf("expected unknown, got %s", got.Status)
	}
	if kind, _, err := store.Claim("sess-1", "orders", "op-1", fp1); err != nil || kind != writes.Claimed {
		t.Fatalf("expected claimed, got %s %v", kind, err)
	}
	if _, _, err := store.Claim("sess-1", "orders", "op-1", fp2); err == nil {
		t.Fatal("expected conflict error")
	}
	if _, err := store.Commit("sess-1", "orders", "op-1", map[string]any{"cancelled": true}); err != nil {
		t.Fatalf("commit failed: %v", err)
	}
	if kind, rec, err := store.Claim("sess-1", "orders", "op-1", fp1); err != nil || kind != writes.AlreadyCommitted || rec == nil {
		t.Fatalf("expected already_committed, got %s %+v %v", kind, rec, err)
	}
}

func TestClientHTTP(t *testing.T) {
	var gotProto, gotMethod, gotName string
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		gotProto = r.Header.Get("MCP-Protocol-Version")
		gotMethod = r.Header.Get("Mcp-Method")
		gotName = r.Header.Get("Mcp-Name")
		var msg map[string]any
		_ = json.NewDecoder(r.Body).Decode(&msg)
		w.Header().Set("Content-Type", "application/json")
		_ = json.NewEncoder(w).Encode(map[string]any{
			"jsonrpc": "2.0",
			"id":      msg["id"],
			"result": map[string]any{
				"isError":           false,
				"structuredContent": map[string]any{"tool": gotName},
			},
		})
	}))
	defer srv.Close()

	c := client.New(srv.URL+"/mcp/blitz", client.WithHeader("Authorization", "Bearer test"))
	res, err := c.Status(context.Background())
	if err != nil {
		t.Fatalf("status failed: %v", err)
	}
	if res.IsError || res.StructuredContent["tool"] != "status" {
		t.Fatalf("unexpected status reply: %+v", res)
	}
	if gotProto != client.MCPLatest || gotMethod != "tools/call" || gotName != "status" {
		t.Fatalf("unexpected headers: proto=%q method=%q name=%q", gotProto, gotMethod, gotName)
	}
}

func TestClientExactToolExecuteSchemaAndNonObjectAcrossEras(t *testing.T) {
	type reqLog struct {
		proto  string
		method string
		name   string
		args   map[string]any
	}
	var logs []reqLog
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		var msg map[string]any
		_ = json.NewDecoder(r.Body).Decode(&msg)
		params, _ := msg["params"].(map[string]any)
		toolName, _ := params["name"].(string)
		toolArgs, _ := params["arguments"].(map[string]any)
		logs = append(logs, reqLog{
			proto:  r.Header.Get("MCP-Protocol-Version"),
			method: r.Header.Get("Mcp-Method"),
			name:   toolName,
			args:   toolArgs,
		})
		w.Header().Set("Content-Type", "application/json")
		var result map[string]any
		if toolName == "items_list" {
			// Bare array result: structuredContent omitted per MCP 2025-11-25.
			result = map[string]any{
				"isError": false,
				"content": []any{map[string]any{"type": "text", "text": `["a","b"]`}},
			}
		} else {
			result = map[string]any{
				"isError": false,
				"structuredContent": map[string]any{
					"outcome": "done",
					"tool":    toolName,
				},
			}
		}
		_ = json.NewEncoder(w).Encode(map[string]any{
			"jsonrpc": "2.0",
			"id":      msg["id"],
			"result":  result,
		})
	}))
	defer srv.Close()

	for _, ver := range []string{client.MCPLatest, client.MCPLegacy} {
		c := client.New(
			srv.URL+"/mcp/blitz",
			client.WithProtocolVersion(ver),
			client.WithToolPrefix("kv_"),
		)
		direct, err := c.CallExactTool(context.Background(), "items_list", map[string]any{"limit": 2})
		if err != nil {
			t.Fatalf("CallExactTool (%s): %v", ver, err)
		}
		arr, ok := direct.Value.([]any)
		if !ok || len(arr) != 2 || arr[0] != "a" || arr[1] != "b" {
			t.Fatalf("expected bare array Value [a b], got %#v", direct.Value)
		}
		if direct.StructuredContent != nil {
			t.Fatalf("expected nil StructuredContent for bare array, got %#v", direct.StructuredContent)
		}

		ea, err := c.ExecuteAction(context.Background(), "items.write", map[string]any{"key": "k"}, "op-1")
		if err != nil || ea.StructuredContent["tool"] != "kv_execute" {
			t.Fatalf("ExecuteAction (%s) failed: %v %+v", ver, err, ea)
		}
		ep, err := c.ExecuteProgram(context.Background(), "return 1;", "op-2", "ts", 5000)
		if err != nil || ep.StructuredContent["tool"] != "kv_execute" {
			t.Fatalf("ExecuteProgram (%s) failed: %v %+v", ver, err, ep)
		}
	}

	if logs[0].name != "items_list" || logs[0].proto != client.MCPLatest {
		t.Fatalf("unexpected first call: %+v", logs[0])
	}
	if _, hasDomain := logs[1].args["domain"]; hasDomain {
		t.Fatalf("execute action must not send domain field: %+v", logs[1].args)
	}
	if _, hasDomain := logs[2].args["domain"]; hasDomain {
		t.Fatalf("execute program must not send domain field: %+v", logs[2].args)
	}
	if logs[3].proto != client.MCPLegacy || logs[3].method != "" {
		t.Fatalf("expected legacy era without Mcp-Method header: %+v", logs[3])
	}
}
