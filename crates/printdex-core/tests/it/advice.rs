//! AI print advice: part facts measured locally and cached.

use std::fs;
use std::path::Path;

use printdex_core::{Engine, ModelId};

/// An ASCII STL of a closed box from `lo` to `hi`.
pub(crate) fn box_stl(lo: [f32; 3], hi: [f32; 3]) -> String {
    let v = |i: usize| {
        [
            if i & 1 == 0 { lo[0] } else { hi[0] },
            if i & 2 == 0 { lo[1] } else { hi[1] },
            if i & 4 == 0 { lo[2] } else { hi[2] },
        ]
    };
    let quads = [
        [0, 2, 3, 1],
        [4, 5, 7, 6],
        [0, 1, 5, 4],
        [2, 6, 7, 3],
        [0, 4, 6, 2],
        [1, 3, 7, 5],
    ];
    let mut s = String::from("solid box\n");
    for q in quads {
        for t in [[q[0], q[1], q[2]], [q[0], q[2], q[3]]] {
            s.push_str("facet normal 0 0 0\nouter loop\n");
            for i in t {
                let p = v(i);
                s.push_str(&format!("vertex {} {} {}\n", p[0], p[1], p[2]));
            }
            s.push_str("endloop\nendfacet\n");
        }
    }
    s.push_str("endsolid box\n");
    s
}

pub(crate) struct Fx {
    pub dir: tempfile::TempDir,
    pub engine: Engine,
}

impl Fx {
    /// A library at `<tmp>/lib` holding `files` (path, content).
    pub(crate) async fn new(files: &[(&str, String)]) -> Fx {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("lib");
        for (f, body) in files {
            let p = root.join(f);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(p, body).unwrap();
        }
        let engine = Engine::open(&dir.path().join("data")).await.unwrap();
        let lib = engine.add_library(&root, None).await.unwrap();
        engine
            .rescan(lib.id, tokio_util::sync::CancellationToken::new())
            .await
            .unwrap();
        Fx { dir, engine }
    }

    pub(crate) fn root(&self) -> std::path::PathBuf {
        self.dir.path().join("lib")
    }

    pub(crate) async fn only_model(&self) -> ModelId {
        let hits = self.engine.search("", 10).await.unwrap();
        assert_eq!(hits.len(), 1, "{hits:?}");
        hits[0].id
    }
}

fn remove(p: &Path) {
    fs::remove_file(p).unwrap();
}

#[tokio::test]
async fn model_facts_measures_each_part() {
    let fx = Fx::new(&[
        ("m/cube.stl", box_stl([0.0; 3], [20.0; 3])),
        ("m/pin.stl", box_stl([0.0; 3], [5.0, 5.0, 60.0])),
    ])
    .await;
    let id = fx.only_model().await;
    let facts = fx.engine.model_facts(id).await.unwrap();
    assert_eq!(facts.len(), 2);
    let mut sizes: Vec<[f32; 3]> = facts.iter().map(|(_, f)| f.unwrap().size_mm).collect();
    sizes.sort_by(|a, b| a[2].total_cmp(&b[2]));
    assert_eq!(sizes, vec![[20.0, 20.0, 20.0], [5.0, 5.0, 60.0]]);
}

#[tokio::test]
async fn model_facts_unreadable_part_is_none() {
    let fx = Fx::new(&[
        ("m/a_good.stl", box_stl([0.0; 3], [20.0; 3])),
        ("m/b_bad.stl", "solid nope\nthis is not an stl\n".to_owned()),
    ])
    .await;
    let id = fx.only_model().await;
    let facts = fx.engine.model_facts(id).await.unwrap();
    assert_eq!(facts.iter().filter(|(_, f)| f.is_some()).count(), 1);
    assert_eq!(facts.iter().filter(|(_, f)| f.is_none()).count(), 1);
}

#[tokio::test]
async fn model_facts_is_cached() {
    let fx = Fx::new(&[("m/cube.stl", box_stl([0.0; 3], [20.0; 3]))]).await;
    let id = fx.only_model().await;
    assert!(fx.engine.model_facts(id).await.unwrap()[0].1.is_some());
    remove(&fx.root().join("m/cube.stl"));
    assert!(fx.engine.model_facts(id).await.unwrap()[0].1.is_some());
}
