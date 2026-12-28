use super::*;

#[cfg(feature = "pdf")]
/// A PDF with one line of text on every page, and none where it is empty.
fn pdf(pages: &[&str]) -> Vec<u8> {
    let kids = (0..pages.len())
        .map(|i| format!("{} 0 R", 4 + 2 * i))
        .collect::<Vec<_>>()
        .join(" ");
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!(
            "<< /Type /Pages /Kids [{kids}] /Count {} /MediaBox [0 0 300 300] >>",
            pages.len()
        ),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_string(),
    ];
    for (i, text) in pages.iter().enumerate() {
        let content = format!("BT /F1 12 Tf 20 200 Td ({text}) Tj ET");
        objects.push(format!(
            "<< /Type /Page /Parent 2 0 R /Resources << /Font << /F1 3 0 R >> >> /Contents {} 0 R >>",
            5 + 2 * i
        ));
        objects.push(format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()));
    }
    let mut file = String::from("%PDF-1.4\n");
    let mut places = Vec::new();
    for (i, object) in objects.iter().enumerate() {
        places.push(format!("{:010} 00000 n \n", file.len()));
        file.push_str(&format!("{} 0 obj\n{object}\nendobj\n", i + 1));
    }
    let (table, count) = (file.len(), objects.len() + 1);
    file.push_str(&format!("xref\n0 {count}\n0000000000 65535 f \n{}", places.concat()));
    file.push_str(&format!(
        "trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n"
    ));
    file.into_bytes()
}

async fn read(folder: &Path, call: serde_json::Value) -> Result<ToolOutput> {
    use crate::tool::Tool as _;
    let ctx = crate::tool::ToolContext {
        session_id: "read-media".into(),
        message_id: "m".into(),
        tool_call_id: "c".into(),
        working_dir: Some(folder.to_path_buf()),
        stdin_request_tx: None,
        graceful_shutdown_signal: None,
        execution_mode: crate::tool::ToolExecutionMode::Direct,
    };
    super::super::ReadTool::new().execute(call, ctx).await
}

#[cfg(feature = "pdf")]
#[tokio::test]
async fn a_pdf_is_read_by_its_pages() {
    let folder = tempfile::tempdir().unwrap();
    // Without an ending, its first bytes tell what it is.
    for name in ["a.pdf", "upload"] {
        std::fs::write(folder.path().join(name), pdf(&["First", "", "Third"])).unwrap();
    }
    let path = folder.path();
    let text = async |call| read(path, call).await.unwrap().output;

    let whole = text(serde_json::json!({"file_path": "upload"})).await;
    let parts = [
        "Pages: 3\n",
        "--- Page 1 ---\nFirst\n",
        "--- Page 3 ---\nThird\n",
        "No text on page 2:",
    ];
    assert!(parts.iter().all(|part| whole.contains(part)), "{whole}");
    for call in [
        serde_json::json!({"file_path": "a.pdf:3"}),
        serde_json::json!({"file_path": "a.pdf:-1"}),
        serde_json::json!({"file_path": "a.pdf", "start_line": 3}),
    ] {
        let last = text(call.clone()).await;
        assert!(
            last.contains("Third") && !last.contains("First") && !last.contains("page 2"),
            "{call}: {last}"
        );
    }
    let past = text(serde_json::json!({"file_path": "a.pdf:9-12"})).await;
    assert!(past.contains("picks pages, 1 to 3"), "{past}");
}

#[tokio::test]
async fn a_file_that_is_no_text_is_named() {
    let folder = tempfile::tempdir().unwrap();
    let mut document = b"PK\x03\x04".to_vec();
    document.extend_from_slice(&[0; 9000]);
    document.extend_from_slice(b"word/document.xml");
    let korean = encoding_rs::EUC_KR.encode("설정 파일입니다\n").0.into_owned();
    let cases: [(&str, &[u8], &str); 4] = [
        ("report", &document, "a Word document"),
        ("ini", &korean, "iconv -f CP949"),
        ("reg", b"\xff\xfeh\0i\0", "iconv -f UTF-16"),
        ("latin", b"caf\xe9\n", "iconv -f <its encoding>"),
    ];
    for (name, bytes, expected) in cases {
        std::fs::write(folder.path().join(name), bytes).unwrap();
        let refused = read(folder.path(), serde_json::json!({"file_path": name}))
            .await
            .unwrap_err()
            .to_string();
        assert!(refused.contains(expected), "{refused}");
    }

    // One cut character in a log hides none of its lines.
    let log = [
        &b"started\nuploading \xed\x95\n"[..],
        "끝났습니다\n".repeat(9).as_bytes(),
    ]
    .concat();
    std::fs::write(folder.path().join("run.log"), log).unwrap();
    let shown = read(folder.path(), serde_json::json!({"file_path": "run.log"}))
        .await
        .unwrap()
        .output;
    assert!(
        shown.contains("uploading \u{FFFD}") && shown.contains("끝났습니다") && shown.contains("[1 byte sequences"),
        "{shown}"
    );

    // One pixel, GIF. Its name doesn't say that it is a picture.
    let pixel = b"GIF89a\x01\0\x01\0\x80\0\0\0\0\0\xff\xff\xff,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
    std::fs::write(folder.path().join("shot"), pixel).unwrap();
    let shown = read(folder.path(), serde_json::json!({"file_path": "shot"}))
        .await
        .unwrap();
    assert!(
        shown.output.contains("Dimensions: 1x1") && shown.images.len() == 1,
        "{}",
        shown.output
    );
}
