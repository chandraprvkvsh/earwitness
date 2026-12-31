//! Which device runs the speech model. Never "the first one": on a laptop with two GPUs that is often the slow one.

use crate::Error;
use ew_types::job::Gpu;

/// The devices that whisper.cpp can use, with its own numbers.
#[cfg(feature = "vulkan")]
pub fn gpus() -> Vec<Gpu> {
    whisper_rs::vulkan::list_devices()
        .into_iter()
        .map(|d| Gpu {
            number: d.id,
            name: d.name,
            free_mb: d.vram.free as u64 >> 20,
            total_mb: d.vram.total as u64 >> 20,
        })
        .collect()
}

#[cfg(all(feature = "metal", not(feature = "vulkan")))]
pub fn gpus() -> Vec<Gpu> {
    // A Mac has one, and it shares the main memory.
    vec![Gpu {
        number: 0,
        name: "Metal".into(),
        free_mb: 0,
        total_mb: 0,
    }]
}

#[cfg(not(any(feature = "vulkan", feature = "metal")))]
pub fn gpus() -> Vec<Gpu> {
    Vec::new()
}

/// Part of the processor, or a program that pretends to be a GPU.
fn is_weak(name: &str) -> bool {
    let name = name.to_lowercase();
    let discrete = ["geforce", "nvidia", "quadro", " rx ", "radeon pro", " arc "];
    let weak = [
        "intel",
        "radeon graphics",
        "vega",
        "renoir",
        "cezanne",
        "raphael",
        "phoenix",
        "llvmpipe",
    ];
    !discrete.iter().any(|w| name.contains(w)) && weak.iter().any(|w| name.contains(w))
}

/// The device the user named, by name or number, or else the only good one. `None` is the CPU, which has to be
/// asked for.
pub fn choose_gpu(all: &[Gpu], wanted: Option<&str>) -> Result<Option<Gpu>, Error> {
    let list = || {
        let names: Vec<_> = all
            .iter()
            .map(|g| format!("{} {}", g.number, g.name))
            .collect();
        names.join(", ")
    };
    let Some(wanted) = wanted else {
        let good: Vec<&Gpu> = all.iter().filter(|g| !is_weak(&g.name)).collect();
        return match (&good[..], all) {
            ([one], _) => Ok(Some((*one).clone())),
            ([], [one]) => Ok(Some(one.clone())),
            ([], []) => Err(Error::Gpu("no GPU was found".into())),
            _ => Err(Error::Gpu(format!("choose one with `gpu use`: {}", list()))),
        };
    };
    if wanted.eq_ignore_ascii_case("cpu") {
        return Ok(None);
    }
    all.iter()
        .find(|g| g.name == wanted || g.number.to_string() == wanted)
        .map(|g| Some(g.clone()))
        .ok_or_else(|| Error::Gpu(format!("{wanted:?} is not there; found: {}", list())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu(number: i32, name: &str) -> Gpu {
        Gpu {
            number,
            name: name.into(),
            free_mb: 0,
            total_mb: 0,
        }
    }

    #[test]
    fn the_integrated_gpu_is_never_taken_by_default() {
        let both = [
            gpu(0, "AMD Radeon Graphics (RADV RENOIR)"),
            gpu(1, "NVIDIA GeForce GTX 1650"),
        ];
        let number = |all: &[Gpu], wanted| choose_gpu(all, wanted).map(|g| g.map(|g| g.number));
        assert_eq!(number(&both, None).unwrap(), Some(1));
        assert_eq!(number(&both, Some("0")).unwrap(), Some(0));
        assert_eq!(
            number(&both, Some("NVIDIA GeForce GTX 1650")).unwrap(),
            Some(1)
        );
        assert_eq!(number(&both, Some("cpu")).unwrap(), None);
        assert!(number(&both, Some("GTX 9999")).is_err());
        assert_eq!(
            number(&both[..1], None).unwrap(),
            Some(0),
            "better than nothing"
        );
        assert!(number(&[], None).is_err());
        let two = [gpu(0, "NVIDIA GeForce A"), gpu(1, "NVIDIA GeForce B")];
        assert!(
            number(&two, None)
                .unwrap_err()
                .to_string()
                .contains("1 NVIDIA GeForce B")
        );
    }
}
