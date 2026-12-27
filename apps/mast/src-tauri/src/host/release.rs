/// 삭제 스크립트 본문. 탭 하나가 남기는 파일은 탭별 `HISTFILE`(`tab-<id>`, `zsh-tab-<id>`), 셸 프롬프트 세대(`prompt/tab-<id>`), resume 힌트, 에이전트 훅
/// 디스패처의 상태·lock·진단 파일(`~/.mast/agent-hooks/`), 그리고 쓰다 죽은 프로세스가 남긴
/// 임시 파일(`<파일>.tmp.<pid>`)이다.
///
/// 탭 id 는 10진수 `u64` 라 셸 메타문자가 될 수 없다 — 그대로 박아도 안전하다.
/// `.tmp.*` 만 따옴표 밖에 두어 glob 이 살아 있고, 매치가 없으면 그 리터럴이 그대로
/// 남는데 `rm -f` 는 없는 파일에 침묵한다 (그래서 없는 파일도 조용히 지나간다).
pub(super) fn release_script(tabs: impl IntoIterator<Item = u64>, capture_hint: bool) -> String {
    let mut script = String::from("rm -f --");
    for id in tabs {
        if capture_hint {
            script.insert_str(0, &format!(
                r#"f="$HOME/.mast/resume/tab-{id}"; if [[ -f "$f" && ! -L "$f" ]]; then head -c 301 -- "$f"; fi; "#
            ));
        }
        script.push_str(&format!(
            r#" "$HOME/.mast/history/tab-{id}" "$HOME/.mast/history/zsh-tab-{id}" "$HOME/.mast/prompt/tab-{id}" "$HOME/.mast/resume/tab-{id}" "$HOME/.mast/resume/tab-{id}".tmp.*"#
        ));
        script.push_str(&format!(
            r#" "$HOME/.mast/agent-hooks/tab-{id}.json" "$HOME/.mast/agent-hooks/tab-{id}.lock" "$HOME/.mast/agent-hooks/tab-{id}.diag" "$HOME/.mast/agent-hooks/tab-{id}.json".tmp.* "$HOME/.mast/agent-hooks/tab-{id}.diag".tmp.*"#
        ));
    }
    script
}
