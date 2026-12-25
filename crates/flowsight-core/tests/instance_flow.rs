use flowsight_core::{ButterflySliceResponse, EdgeKind, WorkspaceEngine};
use std::{collections::BTreeSet, fs};

const CPP: &str = r#"
class Port {public: const char *kind; virtual void send()=0;};
class Red:public Port {public: Red(){kind="r";} void send() override {}};
class Blue:public Port {public: Blue(){kind="b"; {int kind=0;}} void send() override {}};
class Pipe {
    Port *channel;
public:
    Pipe(Port *p):channel(p){}
    void flush(){channel->send();}
};
class Derived:public Pipe {public: Derived(Port *p):Pipe(p){}};
class Factory {
public:
    static Port *pick(bool b){if(b) return new Red(); return new Blue();}
    static Pipe *wrap(Port *p){return new Derived(p);}
};
void via(Port *p){p->send();}
void checked(){}
void unchecked(){}
void choose(bool verify){ if(verify){ checked(); }else{ unchecked(); } }
void forward(bool b){ choose(b); }
class View {
    Port *primary;
    Port *second;
    Pipe *pipe;
public:
    void init(bool a,bool b){
        primary=Factory::pick(a);
        second=Factory::pick(b);
        pipe=Factory::wrap(primary);
    }
    void red(){ if(primary->kind=="r") pipe->flush(); }
    void blue(){ if(primary->kind=="r") return; pipe->flush(); }
    void both(){ if(primary->kind=="r") pipe->flush(); else pipe->flush(); }
    void independent(){ if(second->kind=="r") pipe->flush(); }
    void otherField(){ if(primary->color=="r") pipe->flush(); }
    void uncertain(bool b){ if(primary->kind=="r" || b) pipe->flush(); }
    void alias(){ Port *p=primary; if(p->kind=="r") via(p); }
    void newObject(){ Port *p=new Blue(); via(p); }
    void changed(){ Port *p=new Blue(); if(p->kind=="b"){p=new Red(); via(p);} }
    void copied(){ Port *p=new Red(); Port *q=p; p=new Blue(); via(q); }
    void shadows(){
        Port *primary=new Red();
        if(primary->kind=="r") pipe->flush();
    }
    void bind(){
        connect(action, SIGNAL(clicked()), this, SLOT(red()));
        connect(button, &Button::clicked, this, &View::blue);
    }
    void yes(){forward(true);}
    void no(){forward(false);}
};
"#;
fn graph() -> (tempfile::TempDir, WorkspaceEngine) {
    let d = tempfile::tempdir().unwrap();
    fs::write(d.path().join("flow.cpp"), CPP).unwrap();
    let (model, cache, _) = WorkspaceEngine::prepare_model(d.path(), Some(d.path()), None, None);
    let e = WorkspaceEngine::build_from_model(model, cache, |_| {}).0;
    (d, e)
}
fn id<'a>(e: &'a WorkspaceEngine, name: &str) -> &'a str {
    e.graph
        .func_meta
        .iter()
        .find(|(_, f)| f.qualified_name == name)
        .unwrap_or_else(|| panic!("missing {name}"))
        .0
}
fn targets(e: &WorkspaceEngine, sl: &ButterflySliceResponse) -> Vec<String> {
    sl.edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::VirtualDispatch)
        .map(|edge| e.graph.func_meta[&edge.target].class_name.clone().unwrap())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}
#[test]
fn concrete_receiver_depends_on_originating_call_and_field() {
    let (_d, e) = graph();
    for (name, expected) in [
        ("red", vec!["Red"]),
        ("blue", vec!["Blue"]),
        ("both", vec!["Blue", "Red"]),
        ("independent", vec!["Blue", "Red"]),
        ("shadows", vec!["Blue", "Red"]),
        ("otherField", vec!["Blue", "Red"]),
        ("uncertain", vec!["Blue", "Red"]),
        ("alias", vec!["Red"]),
        ("newObject", vec!["Blue"]),
        ("copied", vec!["Red"]),
        ("changed", vec!["Red"]),
    ] {
        let sl = e
            .get_butterfly_slice(id(&e, &format!("View::{name}")), 0, 2, 32, true)
            .unwrap();
        assert_eq!(targets(&e, &sl), expected, "{name}");
    }
    let raw = e
        .get_butterfly_slice(id(&e, "Pipe::flush"), 0, 1, 32, true)
        .unwrap();
    assert_eq!(targets(&e, &raw), ["Blue", "Red"]);
}
#[test]
fn sibling_calls_to_one_symbol_do_not_share_context() {
    let (_d, e) = graph();
    let (line, text) = CPP
        .lines()
        .enumerate()
        .find(|(_, l)| l.contains("void both()"))
        .unwrap();
    for ((col, _), expected) in text.match_indices("flush").zip(["Red", "Blue"]) {
        let cursor = e.resolve_at_cursor("flow.cpp", line + 1, col);
        let focus = cursor.focus_symbol.unwrap();
        assert_eq!(focus.id, id(&e, "Pipe::flush"));
        let slice = e
            .graph
            .slice_with_origin(&focus.id, 1, 1, 32, true, cursor.origin_edge_id.as_deref())
            .unwrap();
        assert_eq!(targets(&e, &slice), [expected]);
        let edge = slice
            .edges
            .iter()
            .find(|e| e.kind == EdgeKind::VirtualDispatch)
            .unwrap();
        assert!(!edge.conditions.is_empty());
        let trace = &edge.dispatch_contexts[0];
        assert_eq!(trace.receiver, "this.primary");
        assert_eq!(trace.allocated_types, ["Blue", "Red"]);
        assert_eq!(trace.predicates.len(), 1);
    }
}
#[test]
fn bool_arguments_and_reverse_routes_are_path_specific() {
    let (_d, e) = graph();
    for (entry, take, reject) in [
        ("View::yes", "checked", "unchecked"),
        ("View::no", "unchecked", "checked"),
    ] {
        let slice = e
            .get_butterfly_slice(id(&e, entry), 0, 3, 32, true)
            .unwrap();
        assert!(slice.downstream_nodes.iter().any(|n| n.name == take));
        assert!(!slice.downstream_nodes.iter().any(|n| n.name == reject));
    }
    let slice = e
        .get_butterfly_slice(id(&e, "Blue::send"), 2, 0, 32, true)
        .unwrap();
    assert!(slice.upstream_nodes.iter().any(|n| n.name == "blue"));
    assert!(!slice.upstream_nodes.iter().any(|n| n.name == "red"));
}
