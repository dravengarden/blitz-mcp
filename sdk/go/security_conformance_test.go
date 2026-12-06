package blitz_test

import (
	"encoding/json"
	"errors"
	"strings"
	"testing"

	"github.com/dravengarden/blitz-mcp/sdk/go/security"
)

const securitySchemaPrefix = "2026-07-28/security.schema.json#/$defs/"

// securityBehavior runs the security suite operations through the public
// security API.
func securityBehavior(t *testing.T, op string, d object) any {
	t.Helper()
	switch op {
	case "security.authorize":
		policy := security.Policy{Resource: str(d["resource"]), ResourceMetadata: str(d["resourceMetadata"]), RequiredScopes: decode[[]string](d["requiredScopes"])}
		decision := security.Authorize(policy, security.Grant{Verified: d["verified"] == true, Audiences: decode[[]string](d["audiences"]), Scopes: decode[[]string](d["scopes"])})
		// The fixture contract carries only the step-up challenge header.
		out := object{"status": decision.Status}
		if decision.Error != "" {
			out["error"] = decision.Error
		}
		if decision.Status == 403 {
			out["wwwAuthenticate"] = decision.WWWAuthenticate
		}
		return out
	case "security.issuer":
		return security.ValidateIssuer(str(d["expectedIssuer"]), str(d["iss"]))
	case "security.cimd":
		if err := security.CheckCIMD(decode[security.CIMDFetch](d), security.CIMDOptions{}); err != nil {
			return no(err.Error())
		}
		return ok()
	case "security.lockfile":
		lockfile, err := security.ParseLockfile(mustJSON(t, d["lockfile"]))
		if err != nil {
			return no(err.Error())
		}
		err = security.VerifyLockfile(lockfile, obj(d["snapshots"]))
		var mismatch *security.DigestMismatchError
		switch {
		case err == nil:
			return ok()
		case errors.As(err, &mismatch):
			return object{"ok": false, "reason": err.Error(), "changed": mismatch.Changed}
		default:
			return no(err.Error())
		}
	default:
		t.Fatalf("unsupported operation %s", op)
		return nil
	}
}

// securityRuntimeValid cross-checks a security schema assertion against the
// corresponding runtime validator. It reports false for other schemas.
func securityRuntimeValid(t *testing.T, schema string, v any) (valid, checked bool) {
	t.Helper()
	def, found := strings.CutPrefix(schema, securitySchemaPrefix)
	if !found {
		return false, false
	}
	b := mustJSON(t, v)
	var err error
	switch def {
	case "ProtectedResourceMetadata":
		_, err = security.ParseProtectedResourceMetadata(b)
	case "AuthorizationServerMetadata":
		_, err = security.ParseAuthorizationServerMetadata(b)
	case "CimdDraft00":
		doc, isObject := v.(object)
		if !isObject {
			return false, true
		}
		err = security.ValidateCIMDDocument(decode[map[string]any](doc))
	case "DpopProofShape":
		_, err = security.ParseDPoPProof(b)
	case "Lockfile":
		_, err = security.ParseLockfile(b)
	default:
		t.Fatalf("no runtime validator for %s", def)
	}
	return err == nil, true
}

func mustJSON(t *testing.T, v any) []byte {
	t.Helper()
	b, err := json.Marshal(v)
	if err != nil {
		t.Fatal(err)
	}
	return b
}
