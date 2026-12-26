//! Finds the video hardware the app can use: what FFmpeg supports, and which graphics cards were
//! passed into the container.

use std::path::Path;
use std::time::Duration;

use serde::Serialize;
use tokio::process::Command;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Accelerator {
    /// FFmpeg's name for the method.
    pub value: String,
    pub label: String,
    pub device_found: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Vendor {
    Intel,
    Amd,
    Nvidia,
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
struct Card {
    vendor: Vendor,
    device: String,
    /// The exact model, when it can be looked up.
    model: Option<String>,
}

pub async fn accelerators() -> Vec<Accelerator> {
    let mut cards = drm_cards(Path::new("/dev/dri"), Path::new("/sys/class/drm"));
    add_nvidia(&mut cards).await;
    usable(&ffmpeg_methods().await, &cards)
}

/// Offers a method only if FFmpeg has it and a card for it is there.
fn usable(methods: &[String], cards: &[Card]) -> Vec<Accelerator> {
    let mut found = vec![Accelerator {
        value: "none".into(),
        label: "None (CPU)".into(),
        device_found: true,
        device: None,
    }];
    let has = |method: &str| methods.iter().any(|known| known == method);
    let card = |vendor| cards.iter().find(|card| card.vendor == vendor);
    let mut add = |method: &str, name: &str, vendor: &str, card: &Card| {
        let label = match &card.model {
            Some(model) => format!("{model} — {name} ({})", card.device),
            None => format!("{vendor} ({name}) ({})", card.device),
        };
        found.push(Accelerator {
            value: method.into(),
            label,
            device_found: true,
            device: Some(card.device.clone()),
        });
    };

    if let Some(nvidia) = card(Vendor::Nvidia) {
        if has("cuda") {
            add("cuda", "CUDA", "NVIDIA", nvidia);
        } else if has("nvdec") {
            add("nvdec", "NVDEC", "NVIDIA", nvidia);
        }
    }
    if let Some(intel) = card(Vendor::Intel).filter(|_| has("qsv")) {
        add("qsv", "QSV", "Intel QuickSync", intel);
    }
    if let Some(amd) = card(Vendor::Amd).filter(|_| has("amf")) {
        add("amf", "AMF", "AMD", amd);
    }
    // VAAPI also works on a card whose maker could not be read.
    let vaapi = [
        (Vendor::Intel, "Intel"),
        (Vendor::Amd, "AMD"),
        (Vendor::Unknown, "Intel/AMD"),
    ];
    let vaapi = vaapi
        .into_iter()
        .find_map(|(vendor, name)| Some((card(vendor)?, name)));
    if let Some((card, vendor)) = vaapi.filter(|_| has("vaapi")) {
        add("vaapi", "VAAPI", vendor, card);
    }
    found
}

fn drm_cards(devices: &Path, details: &Path) -> Vec<Card> {
    let mut nodes: Vec<String> = std::fs::read_dir(devices)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("renderD"))
        .collect();
    nodes.sort();
    let read = |node: &str, file: &str| {
        let text = std::fs::read_to_string(details.join(node).join("device").join(file)).ok()?;
        Some(text.trim().trim_start_matches("0x").to_ascii_lowercase())
    };
    nodes
        .into_iter()
        .map(|node| {
            let vendor_id = read(&node, "vendor").unwrap_or_default();
            let device_id = read(&node, "device").unwrap_or_default();
            Card {
                vendor: match vendor_id.as_str() {
                    "8086" => Vendor::Intel,
                    "1002" => Vendor::Amd,
                    "10de" => Vendor::Nvidia,
                    _ => Vendor::Unknown,
                },
                device: format!("{}/{node}", devices.display()),
                model: ["/usr/share/misc/pci.ids", "/usr/share/hwdata/pci.ids"]
                    .iter()
                    .find_map(|list| std::fs::read(list).ok())
                    .and_then(|list| {
                        model_name(&String::from_utf8_lossy(&list), &vendor_id, &device_id)
                    }),
            }
        })
        .collect()
}

/// Looks up a card in the public list of PCI devices. Vendors start a line, and their devices
/// follow, indented by one tab.
fn model_name(list: &str, vendor_id: &str, device_id: &str) -> Option<String> {
    if vendor_id.is_empty() || device_id.is_empty() {
        return None;
    }
    let mut lines = list.lines().skip_while(|line| !line.starts_with(vendor_id));
    let vendor = lines.next()?[vendor_id.len()..].trim();
    let device = lines
        .take_while(|line| line.starts_with('\t') || line.starts_with('#') || line.is_empty())
        .filter_map(|line| line.strip_prefix('\t'))
        .find_map(|line| line.strip_prefix(device_id))?
        .trim();
    let vendor = match vendor_id {
        "8086" => "Intel",
        "1002" => "AMD",
        "10de" => "NVIDIA",
        _ => vendor,
    };
    Some(format!("{vendor} {device}"))
}

/// NVIDIA's own driver has its own device files, and its own tool that knows the exact model.
async fn add_nvidia(cards: &mut Vec<Card>) {
    if let Some(card) = cards.iter_mut().find(|card| card.vendor == Vendor::Nvidia) {
        if card.model.is_none() {
            card.model = nvidia_model().await;
        }
    } else if let Some(device) = nvidia_device() {
        cards.push(Card {
            vendor: Vendor::Nvidia,
            device,
            model: nvidia_model().await,
        });
    }
}

fn nvidia_device() -> Option<String> {
    let mut numbered: Vec<String> = std::fs::read_dir("/dev")
        .ok()?
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| {
            name.strip_prefix("nvidia")
                .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
        })
        .collect();
    numbered.sort();
    numbered.first().map(|name| format!("/dev/{name}"))
}

async fn output_of(command: &mut Command) -> Option<String> {
    let output = command.kill_on_drop(true).output();
    let output = tokio::time::timeout(Duration::from_secs(10), output)
        .await
        .ok()?
        .ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

async fn nvidia_model() -> Option<String> {
    let mut command = Command::new("nvidia-smi");
    command.args(["--query-gpu=name", "--format=csv,noheader"]);
    let output = output_of(&mut command).await?;
    output
        .lines()
        .next()
        .map(|line| line.trim().to_owned())
        .filter(|line| !line.is_empty())
}

async fn ffmpeg_methods() -> Vec<String> {
    let mut command = Command::new("ffmpeg");
    command.args(["-hide_banner", "-hwaccels"]);
    let Some(output) = output_of(&mut command).await else {
        tracing::warn!("FFmpeg did not list its hardware methods");
        return Vec::new();
    };
    output
        .lines()
        .map(str::trim)
        .skip_while(|line| !line.starts_with("Hardware acceleration methods"))
        .skip(1)
        .filter(|line| !line.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(vendor: Vendor, model: Option<&str>) -> Card {
        Card {
            vendor,
            device: "/dev/dri/renderD128".into(),
            model: model.map(String::from),
        }
    }

    fn values(cards: &[Card]) -> Vec<String> {
        let methods = ["cuda", "nvdec", "qsv", "vaapi", "amf"].map(String::from);
        usable(&methods, cards)
            .into_iter()
            .map(|found| found.value)
            .collect()
    }

    #[test]
    fn only_methods_of_the_cards_present_are_offered() {
        assert_eq!(values(&[]), ["none"]);
        assert_eq!(
            values(&[card(Vendor::Intel, None)]),
            ["none", "qsv", "vaapi"]
        );
        assert_eq!(values(&[card(Vendor::Amd, None)]), ["none", "amf", "vaapi"]);
        assert_eq!(values(&[card(Vendor::Nvidia, None)]), ["none", "cuda"]);
        assert_eq!(values(&[card(Vendor::Unknown, None)]), ["none", "vaapi"]);
        assert_eq!(usable(&[], &[card(Vendor::Amd, None)]).len(), 1);
    }

    #[test]
    fn cards_are_shown_by_model_when_it_is_known() {
        let methods = ["vaapi".to_owned()];
        let label = |model| {
            usable(&methods, &[card(Vendor::Amd, model)])[1]
                .label
                .clone()
        };
        assert_eq!(
            label(Some("AMD Raphael")),
            "AMD Raphael — VAAPI (/dev/dri/renderD128)"
        );
        assert_eq!(label(None), "AMD (VAAPI) (/dev/dri/renderD128)");

        let list = "# list\n1002  Advanced Micro Devices, Inc. [AMD/ATI]\n\t164e  Raphael\n\t\t1002 164e  Board\n8086  Intel Corporation\n\t56a0  DG2 [Arc A770]\n";
        assert_eq!(
            model_name(list, "1002", "164e").as_deref(),
            Some("AMD Raphael")
        );
        assert_eq!(
            model_name(list, "8086", "56a0").as_deref(),
            Some("Intel DG2 [Arc A770]")
        );
        assert_eq!(model_name(list, "1002", "56a0"), None);
        assert_eq!(model_name(list, "", ""), None);
    }
}
