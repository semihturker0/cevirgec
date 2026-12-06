//! A tiny hard-coded dictionary so the prototype has something to show.
//! It will be replaced by term packs and the AI provider.

use crate::Analysis;

pub fn analyze(piece: &str) -> Analysis {
    let key = piece.trim().to_lowercase();
    let entry = match key.as_str() {
        "consensus" => Some((
            "/kənˈsensəs/",
            "isim",
            "consensus",
            "uzlaşı, mutabakat",
            "Dağıtık bir sistemde düğümlerin çoğunluğunun tek bir değer üzerinde anlaşması.",
            "Raft is a consensus algorithm designed to be easy to understand.",
        )),
        "acknowledge" => Some((
            "/əkˈnɒlɪdʒ/",
            "fiil",
            "acknowledge",
            "alındığını bildirmek",
            "Bir mesajın ya da kaydın ulaştığını göndericiye onaylamak (ACK).",
            "The server acknowledges every packet it receives.",
        )),
        "committed" => Some((
            "/kəˈmɪtɪd/",
            "sıfat",
            "commit",
            "kesinleşmiş, işlenmiş",
            "Çoğunluk tarafından kabul edildiği için artık geri alınmayacak kayıt.",
            "Once an entry is committed, it is safe to apply.",
        )),
        "election" => Some((
            "/ɪˈlekʃən/",
            "isim",
            "election",
            "seçim (lider seçimi)",
            "Lider sessiz kalınca düğümlerin yeni bir lider belirlemek için oy vermesi.",
            "A new election starts when the timeout expires.",
        )),
        _ => None,
    };

    match entry {
        Some((pronunciation, pos, lemma, meaning, explanation, example)) => Analysis {
            found: true,
            word: piece.into(),
            lemma: lemma.into(),
            pronunciation: pronunciation.into(),
            part_of_speech: pos.into(),
            meaning: meaning.into(),
            explanation: explanation.into(),
            example: example.into(),
            source: "Terim paketinden · Yazılım (demo) · 0 token".into(),
            saved: false, // the caller checks the store and sets this
        },
        None => Analysis {
            found: false,
            word: piece.into(),
            ..Default::default()
        },
    }
}
