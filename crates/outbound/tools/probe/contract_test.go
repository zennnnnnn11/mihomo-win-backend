// Compiled only via verify.py's temporary overlay. The registry is appended
// from files selected by "go list" for the current build profile.
package outbound

import (
	"encoding"
	"encoding/json"
	"os"
	"path/filepath"
	"reflect"
	"slices"
	"strings"
	"testing"

	"github.com/metacubex/mihomo/common/structure"
	"github.com/metacubex/mihomo/common/yaml"
)

type wireShape struct {
	Kind, Object string
	Pointer      bool
	Key, Element *wireShape
}

type wireObject struct {
	Name   string `json:"go_name"`
	Tag    string `json:"decoder_tag"`
	Fields []struct {
		Name              string `json:"go_name"`
		Key, Tag          string
		Required          bool `json:"required_when_object_decoded"`
		Flatten, Excluded bool
		Shape             wireShape
	}
}

type contract map[string]wireObject

type wireBranch struct {
	Key, Object string
	Values      []string `json:"selector_values"`
}

type snapshot struct {
	Objects   contract
	Shared    wireBranch `json:"shared_secondary_decoder"`
	Protocols []struct {
		Type     string
		Variants []wireBranch `json:"build_variants"`
		Decoders []wireBranch `json:"secondary_decoders"`
	}
}

// Build a populated destination and its untyped input in lockstep. Traverse
// every edge, including nested pointers, map keys and collection elements.
func (c contract) sample(t *testing.T, typ reflect.Type, s wireShape, tag string) (reflect.Value, any) {
	t.Helper()
	if s.Pointer != (typ.Kind() == reflect.Pointer) {
		t.Fatalf("pointer mismatch for %v: %+v", typ, s)
	}
	target := reflect.New(typ).Elem()
	if s.Pointer {
		s.Pointer = false
		elem, input := c.sample(t, typ.Elem(), s, tag)
		return elem.Addr(), input
	}
	kind := typ.Kind().String()
	text, hasText := target.Addr().Interface().(encoding.TextUnmarshaler)
	switch {
	case hasText:
		kind = "text"
	case typ.Kind() == reflect.Struct:
		kind = "object"
	case typ.Kind() == reflect.Slice:
		kind = "list"
	case typ.Kind() == reflect.Interface:
		kind = "any"
	}
	if kind != s.Kind {
		t.Fatalf("kind mismatch: %v vs %+v", typ, s)
	}
	switch kind {
	case "object":
		obj, ok := c[s.Object]
		if !ok || registry[s.Object] != typ || obj.Tag != tag || obj.Name != typ.Name() || len(obj.Fields) != typ.NumField() {
			t.Fatalf("object mismatch: %s / %s / %s", s.Object, typ, tag)
		}
		input := map[string]any{}
		for i, f := range obj.Fields {
			actual := typ.Field(i)
			raw := actual.Tag.Get(tag)
			parts := strings.Split(raw, ",")
			key := parts[0]
			if key == "" {
				key = actual.Name
			}
			flatten := actual.Anonymous && actual.Type.Kind() == reflect.Struct || slices.Contains(parts[1:], "squash")
			if actual.Name != f.Name || raw != f.Tag || key != f.Key || flatten != f.Flatten ||
				f.Excluded != (key == "-" || !actual.IsExported()) || f.Required == slices.Contains(parts[1:], "omitempty") {
				t.Fatalf("field metadata differs: %s.%s vs %+v", typ, actual.Name, f)
			}
			if f.Excluded {
				continue
			}
			value, src := c.sample(t, actual.Type, f.Shape, tag)
			target.Field(i).Set(value)
			fields := map[string]any{key: src}
			if flatten {
				fields = src.(map[string]any)
			}
			for k, v := range fields {
				if _, duplicate := input[k]; duplicate {
					t.Fatalf("duplicate %s.%s", typ, k)
				}
				input[k] = v
			}
		}
		return target, input
	case "list":
		sample, in := c.sample(t, typ.Elem(), *s.Element, tag)
		target.Set(reflect.Append(target, sample))
		return target, []any{in}
	case "map":
		key, k := c.sample(t, typ.Key(), *s.Key, tag)
		value, v := c.sample(t, typ.Elem(), *s.Element, tag)
		target.Set(reflect.MakeMap(typ))
		target.SetMapIndex(key, value)
		return target, map[string]any{k.(string): v}
	case "text":
		const value = "ipv6-prefer"
		if err := text.UnmarshalText([]byte(value)); err != nil {
			t.Fatal(err)
		}
		return target, value
	case "any", "string":
		target.Set(reflect.ValueOf("样本🚀"))
	case "bool":
		target.SetBool(true)
	case "int", "int32", "int64":
		target.SetInt(-12)
		return target, -12
	case "uint8", "uint16", "uint32", "uint64":
		target.SetUint(17)
		return target, 17
	case "float64":
		target.SetFloat(0.375)
	default:
		t.Fatalf("unhandled leaf %s", typ)
	}
	return target, target.Interface()
}

func readSnapshot(t *testing.T) snapshot {
	raw, err := os.ReadFile(os.Getenv("OUTBOUND_SPEC"))
	if err != nil {
		t.Fatal(err)
	}
	var spec snapshot
	if err := json.Unmarshal(raw, &spec); err != nil {
		t.Fatal(err)
	}
	return spec
}

func decodeSample(t *testing.T, id string, tag string, src map[string]any) reflect.Value {
	t.Helper()
	options := structure.Option{TagName: tag, WeaklyTypedInput: true}
	if tag == "proxy" {
		options.KeyReplacer = structure.DefaultKeyReplacer
	}
	got := reflect.New(registry[id])
	if err := structure.NewDecoder(options).Decode(src, got.Interface()); err != nil {
		t.Fatalf("%s: %v", id, err)
	}
	return got.Elem()
}

func TestOutboundContract(t *testing.T) {
	spec := readSnapshot(t)
	for id, typ := range registry {
		t.Run(id, func(t *testing.T) {
			tag := spec.Objects[id].Tag
			want, src := spec.Objects.sample(t, typ, wireShape{Kind: "object", Object: id}, tag)
			got := decodeSample(t, id, tag, src.(map[string]any))
			if !reflect.DeepEqual(got.Interface(), want.Interface()) {
				t.Fatalf("decode mismatch for %v: got %#v, want %#v", typ, got.Interface(), want.Interface())
			}
		})
	}
}

func (c contract) input(t *testing.T, id string) map[string]any {
	_, src := c.sample(t, registry[id], wireShape{Kind: "object", Object: id}, c[id].Tag)
	return src.(map[string]any)
}

// Read both Rust outputs through mihomo's YAML entry point. Compare every
// emitted key and value before Decode, which tolerates unknown keys.
func TestOutboundDocuments(t *testing.T) {
	spec := readSnapshot(t)
	for _, format := range []string{"json", "yaml"} {
		data, err := os.ReadFile(filepath.Join(os.Getenv("OUTBOUND_FIXTURES"), "nodes."+format))
		if err != nil {
			t.Fatal(err)
		}
		var doc struct {
			Proxies []map[string]any `yaml:"proxies"`
		}
		if err := yaml.Unmarshal(data, &doc); err != nil {
			t.Fatal(err)
		}
		i := 0
		for _, p := range spec.Protocols {
			var root string
			for _, v := range p.Variants {
				if registry[v.Object] != nil {
					root = v.Object
				}
			}
			branches := p.Decoders
			if len(branches) == 0 {
				branches = []wireBranch{{}}
			}
			for _, branch := range branches {
				if i >= len(doc.Proxies) {
					t.Fatalf("missing %s fixture for %s", format, p.Type)
				}
				raw := doc.Proxies[i]
				i++
				t.Run(format+"-"+p.Type+"-"+strings.Join(branch.Values, "-"), func(t *testing.T) {
					want := spec.Objects.input(t, root)
					want["type"] = p.Type
					want[spec.Shared.Key] = spec.Objects.input(t, spec.Shared.Object)
					if branch.Object != "" {
						opts := spec.Objects.input(t, branch.Object)
						if p.Type == "ss" {
							want["plugin"] = branch.Values[0]
						} else if len(branch.Values) > 0 {
							opts["mode"] = branch.Values[0]
						}
						want[branch.Key] = opts
					}
					if !reflect.DeepEqual(raw, want) {
						t.Fatalf("wire mismatch: got %#v, want %#v", raw, want)
					}
					decodeSample(t, root, "proxy", raw)
					decodeSample(t, spec.Shared.Object, "proxy", raw[spec.Shared.Key].(map[string]any))
					if branch.Object != "" {
						decodeSample(t, branch.Object, "obfs", raw[branch.Key].(map[string]any))
					}
				})
			}
		}
		if i != len(doc.Proxies) {
			t.Fatal("unexpected proxy count")
		}
	}
}
