//! O histórico só cresce por acréscimo, para o cache de prompt valer. Quando enche, uma limpeza
//! grande e rara é melhor que várias pequenas: cada mudança no passado invalida o cache.

use serde_json::Value;

/// Saídas de ferramenta recentes que a limpeza nunca toca.
const KEEP_OUTPUTS: usize = 6;
const SMALL: usize = 400;
const REMOVED: &str = "(old output removed to save context; run the tool again if needed)";

/// Encurta saídas antigas, se isso tirar ao menos `min` caracteres. Devolve quantos saíram.
pub(crate) fn prune(items: &mut [Value], min: usize) -> usize {
    let mut recent = 0;
    let mut removed = 0;
    let mut old = Vec::new();
    for (index, item) in items.iter().enumerate().rev() {
        if item["type"] != "function_call_output" {
            continue;
        }
        recent += 1;
        let length = item["output"].as_str().map_or(0, str::len);
        if recent > KEEP_OUTPUTS && length > SMALL {
            removed += length - REMOVED.len();
            old.push(index);
        }
    }
    if removed == 0 || removed < min {
        return 0;
    }
    for index in old {
        items[index]["output"] = REMOVED.into();
    }
    removed
}

/// Estimativa grosseira (4 caracteres por token) para antes da primeira contagem do servidor.
pub(crate) fn estimate(items: &[Value]) -> u64 {
    items
        .iter()
        .map(|i| {
            // Uma imagem custa pelo tamanho em pixels, não pelo texto em base64.
            if is_shot(i) {
                SHOT_TOKENS
            } else {
                i.to_string().len() as u64 / 4
            }
        })
        .sum()
}

const SHOT: &str = "[screenshot returned by the last tool call]";
const SHOT_TOKENS: u64 = 1600;

/// A API só aceita imagem dentro de uma mensagem, não na saída da ferramenta.
pub(crate) fn shot(images: Vec<String>) -> Value {
    let mut content = vec![serde_json::json!({"type": "input_text", "text": SHOT})];
    content.extend(
        images
            .into_iter()
            .map(|url| serde_json::json!({"type": "input_image", "image_url": url})),
    );
    serde_json::json!({"role": "user", "content": content})
}

pub(crate) fn is_shot(item: &Value) -> bool {
    item["content"][0]["text"] == SHOT
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_screenshot_is_cheap_to_count_and_recognizable() {
        let item = shot(vec![
            "data:image/png;base64,".to_owned() + &"A".repeat(400_000),
        ]);
        assert!(is_shot(&item));
        assert!(!is_shot(&json!({"role": "user", "content": "oi"})));
        assert_eq!(estimate(&[item]), SHOT_TOKENS);
    }

    #[test]
    fn only_old_and_large_outputs_are_cut() {
        let mut items: Vec<Value> = (0..10)
            .map(|i| json!({"type": "function_call_output", "call_id": i, "output": "x".repeat(1000)}))
            .collect();
        assert_eq!(prune(&mut items, 10_000), 0, "corte pequeno não compensa");
        assert!(prune(&mut items, 0) > 3000);
        let cut = items.iter().filter(|i| i["output"] == REMOVED).count();
        assert_eq!(cut, 4);
        assert_eq!(items[9]["output"].as_str().unwrap().len(), 1000);
        assert_eq!(prune(&mut items, 0), 0, "nada a cortar de novo");
    }
}
