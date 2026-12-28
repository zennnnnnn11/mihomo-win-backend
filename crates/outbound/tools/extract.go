// Run from crates/outbound with Go 1.25+:
// go run tools/extract.go -repo <path-to-mihomo> -out spec
//
// Only wire metadata and source locations are exported. The two build profiles
// are read together so the result doesn't depend on the host's active tags.
package main

import (
	"encoding/json"
	"flag"
	"fmt"
	"go/ast"
	"go/parser"
	"go/token"
	"go/types"
	"os"
	"os/exec"
	"path"
	"path/filepath"
	"reflect"
	"slices"
	"strconv"
	"strings"
)

const (
	version  = "v1.19.36"
	commit   = "d3dadabf36a8bc9b957f3b023e2b41d47cc17cd0"
	module   = "github.com/metacubex/mihomo/"
	outbound = "adapter/outbound"
)

type location struct {
	File string `json:"file"`
	Line int    `json:"line"`
	End  int    `json:"end_line"`
}

type shape struct {
	Kind    string    `json:"kind"`
	GoType  string    `json:"go_type"`
	Pointer bool      `json:"pointer,omitempty"`
	Object  string    `json:"object,omitempty"`
	Key     *shape    `json:"key,omitempty"`
	Element *shape    `json:"element,omitempty"`
	Text    *location `json:"text_unmarshaler,omitempty"`
}

type field struct {
	Name     string   `json:"go_name"`
	Key      string   `json:"key"`
	Tag      string   `json:"tag"`
	Required bool     `json:"required_when_object_decoded"`
	Flatten  bool     `json:"flatten,omitempty"`
	Excluded bool     `json:"excluded,omitempty"`
	Shape    shape    `json:"shape"`
	Source   location `json:"source"`
}

type object struct {
	Name   string   `json:"go_name"`
	Tag    string   `json:"decoder_tag"`
	Build  string   `json:"go_build,omitempty"`
	Source location `json:"source"`
	Fields []field  `json:"fields"`
}

type variant struct {
	Object      string   `json:"object"`
	Build       string   `json:"go_build,omitempty"`
	Constructor string   `json:"constructor"`
	Source      location `json:"constructor_source"`
}

type decoder struct {
	Key    string   `json:"key"`
	Object string   `json:"object"`
	Path   string   `json:"selector_path,omitempty"`
	Values []string `json:"selector_values,omitempty"`
	Source location `json:"source"`
}

type protocol struct {
	Type      string    `json:"type"`
	Variants  []variant `json:"build_variants"`
	Secondary []decoder `json:"secondary_decoders,omitempty"`
	Source    location  `json:"source"`
}

type declaration[T ast.Node] struct {
	node  T
	file  *ast.File
	build string
}

type index struct {
	repo      string
	positions *token.FileSet
	loaded    map[string]bool
	types     map[string][]declaration[*ast.TypeSpec]
	functions map[string][]declaration[*ast.FuncDecl]
	constants map[string]string
	objects   map[string]*object
}

func must[T any](value T, err error) T {
	if err != nil {
		panic(err)
	}
	return value
}

func (x *index) at(n ast.Node) location {
	start := x.positions.Position(n.Pos())
	return location{start.Filename, start.Line, x.positions.Position(n.End()).Line}
}

func (x *index) load(dir string) {
	if x.loaded[dir] {
		return
	}
	x.loaded[dir] = true
	for _, entry := range must(os.ReadDir(filepath.Join(x.repo, dir))) {
		name := entry.Name()
		if !strings.HasSuffix(name, ".go") || strings.HasSuffix(name, "_test.go") {
			continue
		}
		if dir == "adapter" && name != "parser.go" {
			continue
		}
		rel := path.Join(dir, name)
		src := must(os.ReadFile(filepath.Join(x.repo, rel)))
		file := must(parser.ParseFile(x.positions, rel, src, parser.ParseComments))
		var build string
		for _, group := range file.Comments {
			if group.Pos() > file.Package {
				break
			}
			for _, comment := range group.List {
				if tag, ok := strings.CutPrefix(comment.Text, "//go:build "); ok {
					build = tag
				}
			}
		}
		for _, decl := range file.Decls {
			switch d := decl.(type) {
			case *ast.GenDecl:
				for _, item := range d.Specs {
					switch s := item.(type) {
					case *ast.TypeSpec:
						id := dir + "." + s.Name.Name
						x.types[id] = append(x.types[id], declaration[*ast.TypeSpec]{s, file, build})
					case *ast.ValueSpec:
						if d.Tok != token.CONST {
							continue
						}
						for i, value := range s.Values {
							if lit, ok := value.(*ast.BasicLit); ok && lit.Kind == token.STRING {
								x.constants[dir+"."+s.Names[i].Name] = must(strconv.Unquote(lit.Value))
							}
						}
					}
				}
			case *ast.FuncDecl:
				id := dir + "."
				if d.Recv != nil {
					id += strings.TrimPrefix(types.ExprString(d.Recv.List[0].Type), "*") + "."
				}
				id += d.Name.Name
				x.functions[id] = append(x.functions[id], declaration[*ast.FuncDecl]{d, file, build})
			}
		}
	}
}

func (x *index) imported(file *ast.File, expr *ast.SelectorExpr) string {
	for _, imp := range file.Imports {
		name := must(strconv.Unquote(imp.Path.Value))
		alias := path.Base(name)
		if imp.Name != nil {
			alias = imp.Name.Name
		}
		if alias == types.ExprString(expr.X) && strings.HasPrefix(name, module) {
			dir := strings.TrimPrefix(name, module)
			x.load(dir)
			return dir + "." + expr.Sel.Name
		}
	}
	panic("unresolved import at " + x.at(expr).File)
}

func (x *index) literal(file *ast.File, expr ast.Expr) string {
	if lit, ok := expr.(*ast.BasicLit); ok {
		return must(strconv.Unquote(lit.Value))
	}
	id := x.imported(file, expr.(*ast.SelectorExpr))
	if value, ok := x.constants[id]; ok {
		return value
	}
	panic("missing constant " + id)
}

func (x *index) describe(expr ast.Expr, owner declaration[*ast.TypeSpec], tag string) *shape {
	result := &shape{GoType: types.ExprString(expr)}
	switch t := expr.(type) {
	case *ast.StarExpr:
		result = x.describe(t.X, owner, tag)
		result.GoType, result.Pointer = types.ExprString(t), true
	case *ast.MapType:
		result.Kind = "map"
		result.Key = x.describe(t.Key, owner, tag)
		result.Element = x.describe(t.Value, owner, tag)
	case *ast.ArrayType:
		if t.Len != nil {
			panic("fixed arrays need an explicit wire representation")
		}
		result.Kind = "list"
		result.Element = x.describe(t.Elt, owner, tag)
	case *ast.SelectorExpr:
		id := x.imported(owner.file, t)
		methods := x.functions[id+".UnmarshalText"]
		if len(methods) != 1 {
			panic("unknown imported decoder " + id)
		}
		loc := x.at(methods[0].node)
		result.Kind, result.Text = "text", &loc
	case *ast.Ident:
		if types.Universe.Lookup(t.Name) != nil {
			result.Kind = t.Name
		} else {
			result.Kind = "object"
			result.Object = x.object(t.Name, owner.build, tag)
		}
	default:
		panic("unsupported field type " + result.GoType)
	}
	return result
}

func (x *index) object(name, build, tag string) string {
	defs := x.types[outbound+"."+name]
	if len(defs) != 1 {
		defs = slices.DeleteFunc(slices.Clone(defs), func(d declaration[*ast.TypeSpec]) bool { return d.build != build })
	}
	if len(defs) != 1 {
		panic("missing or ambiguous type " + name + " for " + build)
	}
	d := defs[0]
	loc := x.at(d.node)
	id := tag + ":" + loc.File + ":" + name
	if x.objects[id] != nil {
		return id
	}
	obj := &object{Name: name, Tag: tag, Build: d.build, Source: loc}
	x.objects[id] = obj
	for _, item := range d.node.Type.(*ast.StructType).Fields.List {
		raw := ""
		if item.Tag != nil {
			raw = reflect.StructTag(must(strconv.Unquote(item.Tag.Value))).Get(tag)
		}
		parts := strings.Split(raw, ",")
		for _, flag := range parts[1:] {
			if flag != "omitempty" && flag != "squash" {
				panic("unsupported tag " + raw)
			}
		}
		names := item.Names
		embedded := len(names) == 0
		if embedded {
			names = []*ast.Ident{ast.NewIdent(strings.TrimPrefix(types.ExprString(item.Type), "*"))}
		}
		for _, n := range names {
			f := field{Name: n.Name, Key: parts[0], Tag: raw, Required: !slices.Contains(parts[1:], "omitempty"), Source: x.at(item)}
			if f.Key == "" {
				f.Key = f.Name
			}
			f.Excluded = !n.IsExported() || f.Key == "-"
			if f.Excluded {
				f.Shape.GoType = types.ExprString(item.Type)
			} else {
				f.Shape = *x.describe(item.Type, d, tag)
				f.Flatten = slices.Contains(parts[1:], "squash") || (embedded && f.Shape.Kind == "object" && !f.Shape.Pointer)
			}
			obj.Fields = append(obj.Fields, f)
		}
	}
	return id
}

// Follow the local binding rather than matching variable names across branches.
func destination(call *ast.CallExpr) string {
	expr := call.Args[1]
	for {
		switch e := expr.(type) {
		case *ast.Ident:
			binding := e.Obj.Decl.(*ast.AssignStmt)
			if len(binding.Rhs) != 1 {
				panic("ambiguous decoder binding " + e.Name)
			}
			expr = binding.Rhs[0]
		case *ast.UnaryExpr:
			expr = e.X
		case *ast.CompositeLit:
			return strings.TrimPrefix(types.ExprString(e.Type), "outbound.")
		default:
			panic("unknown decoder destination")
		}
	}
}

func decoderTag(fn *ast.FuncDecl) string {
	for n := range ast.Preorder(fn.Body) {
		if pair, ok := n.(*ast.KeyValueExpr); ok && types.ExprString(pair.Key) == "TagName" {
			return must(strconv.Unquote(pair.Value.(*ast.BasicLit).Value))
		}
	}
	panic("missing decoder tag in " + fn.Name.Name)
}

func (x *index) secondary(fn declaration[*ast.FuncDecl]) []decoder {
	var results []decoder
	ast.PreorderStack(fn.node.Body, nil, func(node ast.Node, stack []ast.Node) bool {
		call, ok := node.(*ast.CallExpr)
		if !ok || types.ExprString(call.Fun) != "decoder.Decode" {
			return true
		}
		d := decoder{Source: x.at(call), Object: x.object(destination(call), fn.build, decoderTag(fn.node))}
		switch types.ExprString(call.Args[0]) {
		case "option.PluginOpts":
			d.Key = "plugin-opts"
		case "option.ObfsOpts":
			d.Key = "obfs-opts"
		default:
			panic("unrecognized secondary decoder")
		}
		for i := len(stack) - 1; i >= 0; i-- {
			switch p := stack[i].(type) {
			case *ast.IfStmt:
				cond, ok := p.Cond.(*ast.BinaryExpr)
				if ok && cond.Op == token.EQL && types.ExprString(cond.X) == "option.Plugin" && stack[i+1] == p.Body {
					d.Path = "plugin"
					d.Values = []string{x.literal(fn.file, cond.Y)}
				}
			case *ast.CaseClause:
				sw := stack[i-2].(*ast.SwitchStmt)
				if types.ExprString(sw.Tag) != "obfsOption.Mode" {
					panic("unknown secondary selector")
				}
				d.Path = "obfs-opts.mode"
				for _, label := range p.List {
					d.Values = append(d.Values, x.literal(fn.file, label))
				}
			}
		}
		results = append(results, d)
		return false
	})
	return results
}

func (x *index) dispatch() ([]protocol, decoder) {
	parser := x.functions["adapter.ParseProxy"][0]
	tag := decoderTag(parser.node)
	var protocols []protocol
	var shared decoder
	for n := range ast.Preorder(parser.node.Body) {
		switch v := n.(type) {
		case *ast.SwitchStmt:
			if types.ExprString(v.Tag) != "proxyType" {
				continue
			}
			for _, stmt := range v.Body.List {
				branch := stmt.(*ast.CaseClause)
				if len(branch.List) == 0 {
					continue
				}
				var option, ctor string
				for child := range ast.Preorder(branch) {
					if call, ok := child.(*ast.CallExpr); ok {
						method := types.ExprString(call.Fun)
						if method == "decoder.Decode" {
							option = destination(call)
						}
						if strings.HasPrefix(method, "outbound.New") {
							ctor = strings.TrimPrefix(method, "outbound.")
						}
					}
				}
				for _, label := range branch.List {
					p := protocol{Type: x.literal(parser.file, label), Source: x.at(branch)}
					for _, fn := range x.functions[outbound+"."+ctor] {
						id := x.object(option, fn.build, tag)
						p.Variants = append(p.Variants, variant{id, fn.build, ctor, x.at(fn.node)})
						p.Secondary = append(p.Secondary, x.secondary(fn)...)
					}
					if len(p.Variants) == 0 {
						panic("missing constructor for " + p.Type)
					}
					protocols = append(protocols, p)
				}
			}
		case *ast.CallExpr:
			if types.ExprString(v.Fun) != "decoder.Decode" || types.ExprString(v.Args[0]) == "mapping" {
				continue
			}
			binding := v.Args[0].(*ast.Ident).Obj.Decl.(*ast.AssignStmt)
			lookup := binding.Rhs[0].(*ast.TypeAssertExpr).X.(*ast.IndexExpr)
			if shared.Key != "" {
				panic("multiple shared decoders")
			}
			shared = decoder{Key: x.literal(parser.file, lookup.Index), Object: x.object(destination(v), "", tag), Source: x.at(v)}
		}
	}
	if len(protocols) != 29 || shared.Key != "smux" {
		panic("unexpected ParseProxy dispatch")
	}
	return protocols, shared
}

func main() {
	root := flag.String("repo", "", "read-only mihomo checkout")
	out := flag.String("out", "spec", "existing output directory outside the checkout")
	flag.Parse()
	if *root == "" {
		flag.Usage()
		os.Exit(2)
	}
	repo := must(filepath.EvalSymlinks(must(filepath.Abs(*root))))
	dest := must(filepath.EvalSymlinks(must(filepath.Abs(*out))))
	if rel, err := filepath.Rel(repo, dest); err == nil && filepath.IsLocal(rel) {
		panic("output inside checkout")
	}
	git := func(args ...string) string {
		options := []string{"--no-optional-locks", "-c", "safe.directory=" + filepath.ToSlash(repo), "-C", repo}
		return strings.TrimSpace(string(must(exec.Command("git", append(options, args...)...).Output())))
	}
	if git("rev-parse", "HEAD") != commit || git("describe", "--tags", "--exact-match") != version || git("status", "--porcelain") != "" {
		panic("expected clean mihomo " + version + " at " + commit)
	}
	x := index{repo: repo, positions: token.NewFileSet(), loaded: map[string]bool{},
		types: map[string][]declaration[*ast.TypeSpec]{}, functions: map[string][]declaration[*ast.FuncDecl]{},
		constants: map[string]string{}, objects: map[string]*object{}}
	x.load(outbound)
	x.load("adapter")
	protocols, shared := x.dispatch()
	spec := map[string]any{"format_version": 1, "core_version": version, "commit": commit,
		"objects": x.objects, "protocols": protocols, "shared_secondary_decoder": shared}
	data := must(json.MarshalIndent(spec, "", "  "))
	file := filepath.Join(dest, "outbound.json")
	if info, err := os.Lstat(file); err == nil && !info.Mode().IsRegular() {
		panic("refusing non-regular output file")
	}
	if err := os.WriteFile(file, append(data, '\n'), 0644); err != nil {
		panic(err)
	}
	fmt.Printf("%d protocols, %d objects\n", len(protocols), len(x.objects))
}
