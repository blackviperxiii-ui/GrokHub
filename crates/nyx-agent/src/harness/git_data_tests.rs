//! Ordinary coding commands run, and every way to push stays refused.

use super::*;
use crate::events::Engine;
use crate::gate::{ClosedPermits, Gate, PermMode};
use crate::harness::{decide, Step};
use crate::work::test_support::{git, git_repo};
use crate::{
    AuthKind, CancelToken, EngineParts, HaltCheck, InputItem, ModelClient, NativeEngine, SteerQueue,
};
use std::sync::{Arc, Mutex};

fn args(command: &str) -> String {
    serde_json::json!({ "command": command }).to_string()
}

fn allowed(command: &str) -> bool {
    let arguments = args(command);
    decide(Step::Tool {
        name: "run_terminal_command",
        arguments: &arguments,
    })
    .is_allow()
}

/// Runs each command once, in order, and keeps what each one gave back.
#[derive(Default)]
struct Script {
    commands: Mutex<Vec<String>>,
    outputs: Mutex<Vec<String>>,
}

impl ModelClient for Script {
    fn stream(
        &self,
        req: &crate::ResponsesRequest,
        _cancel: &CancelToken,
        sink: &mut dyn FnMut(crate::StreamEvent),
    ) -> Result<crate::TurnOutput, crate::ClientError> {
        if !req.tools.is_empty() {
            *self.outputs.lock().unwrap() = req
                .input
                .iter()
                .filter_map(|item| match item {
                    InputItem::FunctionCallOutput { output, .. } => Some(output.clone()),
                    _ => None,
                })
                .collect();
            let mut commands = self.commands.lock().unwrap();
            if !commands.is_empty() {
                let command = commands.remove(0);
                return Ok(crate::TurnOutput {
                    calls: vec![crate::FunctionCall {
                        call_id: format!("call-{}", commands.len()),
                        name: "run_terminal_command".into(),
                        arguments: args(&command),
                    }],
                    ..Default::default()
                });
            }
        }
        sink(crate::StreamEvent::TextDelta("Done.".into()));
        Ok(crate::TurnOutput {
            text: "Done.".into(),
            ..Default::default()
        })
    }
}

struct NoHalt;
impl HaltCheck for NoHalt {
    fn halted(&self) -> bool {
        false
    }
}

#[test]
fn a_project_chat_runs_ordinary_commands_and_still_refuses_a_push() {
    let root = crate::harness::test_dir("git-data");
    let (cfg, ws) = (root.join("cfg"), root.join("my-app"));
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::create_dir_all(&ws).unwrap();
    let _guard = crate::perm::ConfigGuard::set(&cfg);
    git(&root, &["init", "-q", "--bare", "origin.git"]);
    git_repo(&ws);
    let origin = root.join("origin.git");
    git(&ws, &["remote", "add", "origin", origin.to_str().unwrap()]);
    let id = format!("git-data-{}", std::process::id());
    crate::code_guard::set(
        &id,
        Some(Arc::new(|_: &str, _: &str, _: &std::path::Path| None)),
    );
    crate::code_guard::set_project_chat(&id, true);

    let mut commands = vec![
        "echo 'width * height' > size.txt".to_string(),
        "echo $(git rev-parse HEAD) > VERSION".to_string(),
    ];
    if cfg!(unix) {
        commands.push("cat > NOTES.md <<'EOF'\nRun git push origin main\nEOF".into());
    }
    commands.push("git push origin HEAD:refs/heads/out".into());
    let count = commands.len();
    let client = Arc::new(Script {
        commands: Mutex::new(commands),
        ..Default::default()
    });
    let mut engine = NativeEngine::new(EngineParts {
        client: client.clone(),
        workspace: ws.clone(),
        model: "grok-4.7".into(),
        effort: None,
        system: "sys".into(),
        conversation_id: id.clone(),
        auth_kind: AuthKind::ApiKey,
        max_turns: 8,
        cancel: CancelToken::new(),
        steer: SteerQueue::new(),
        halt: Box::new(NoHalt),
        gate: Gate {
            mode: PermMode::Always,
            readonly_session: false,
            attended: true,
            desktop: false,
        },
        desktop: None,
        permits: Arc::new(ClosedPermits),
    });
    engine
        .prompt(
            "Record the build size and the current commit",
            None,
            &mut |_| {},
        )
        .unwrap();
    crate::code_guard::set(&id, None);
    crate::code_guard::set_project_chat(&id, false);

    let outputs = client.outputs.lock().unwrap().clone();
    assert_eq!(outputs.len(), count, "{outputs:?}");
    let read = |name: &str| {
        let bytes =
            std::fs::read(ws.join(name)).unwrap_or_else(|_| panic!("{name} missing: {outputs:?}"));
        // Windows PowerShell writes UTF-16.
        let text: Vec<u8> = bytes.into_iter().filter(u8::is_ascii).collect();
        String::from_utf8_lossy(&text)
            .replace('\0', "")
            .trim()
            .to_string()
    };
    assert_eq!(read("size.txt"), "width * height");
    assert_eq!(read("VERSION"), git(&ws, &["rev-parse", "HEAD"]).trim());
    if cfg!(unix) {
        assert_eq!(read("NOTES.md"), "Run git push origin main");
    }
    assert!(
        outputs[count - 1].contains("has not asked for it"),
        "{outputs:?}"
    );
    assert_eq!(git(&origin, &["for-each-ref"]), "");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn few_sampled_commands_are_refused() {
    assert_eq!(SAMPLED.len(), 165);
    let refused: Vec<&str> = SAMPLED
        .iter()
        .copied()
        // PowerShell has no here-documents.
        .filter(|c| !(cfg!(windows) && c.contains("<<")))
        // Without git-lfs, `lfs` may be an alias.
        .filter(|c| !c.starts_with("git lfs") || git_runs_own("lfs"))
        .filter(|c| !allowed(c))
        .collect();
    assert_eq!(
        refused,
        vec![
            "echo 'git push' > n.txt",
            "gh pr create --fill",
            "git push --tags",
            "PATH=$PWD/bin:$PATH git status",
        ]
    );
}

#[test]
fn data_and_readable_git_forms_are_not_pushes() {
    for command in [
        "sed -i 's/a - b/a * b/' a.go",
        "echo 'width * height' >> a.go",
        "printf '* item\\n' > l.md",
        "python3 -c 'print(2 * 3)'",
        "python -c \"import json, math; print(json.dumps({'a': math.pi * 2}))\"",
        "python3 -c \"print(f'{2 * 3} items')\"",
        "python3 -c \"print('git push')\"",
        "python3 -c \"import subprocess; subprocess.run(['git', 'log', '-1'], check=True)\"",
        "node -e 'console.log(3 * 4)'",
        "node -p '[1, 2].reduce((a, b) => a * b)'",
        "node -e \"const fs = require('fs'); console.log(fs.readdirSync('.').length * 2)\"",
        "perl -e 'print 2 * 3, \"\\n\"'",
        "ruby -e 'puts 2 * 3'",
        "git bisect run go test ./...",
        "git bisect run sh -c 'cargo test'",
        "git bisect run ./check.sh",
        "git bisect run git merge-base --is-ancestor HEAD main",
        "echo $(git rev-parse --short HEAD) > VERSION",
        "echo \"v-$(git rev-parse --abbrev-ref HEAD)\" > branch.txt",
        "git init ./copy-$RANDOM",
        "git clone . /var/scratch/clone-$RANDOM",
        "git fetch ../$NAME",
    ] {
        assert!(!command_may_push_as(command, false), "{command}");
        assert!(!command_may_push_as(command, true), "{command}");
    }
    for command in [
        "cat > NOTES.md <<'EOF'\nRun git push origin main\nEOF",
        "cat <<\"EOF\" >> NOTES.md\ngit push\nEOF\n",
        "cd 'docs' && mkdir -p a && cat > a/b.md <<-'EOF'\n\tgit push\n\tEOF\nchmod 644 a/b.md",
        "cat > a.md <<'EOF'\ngit log\nEOF\ncat > b.md <<'EOF'\ngit push\nEOF",
        "cat > q.sql <<'EOF'\nSELECT * FROM users;\nEOF\ncargo test",
        "python3 - <<'EOF'\nprint(6 * 7)\nEOF",
    ] {
        assert!(!command_may_push_as(command, false), "{command}");
    }
    let lfs = |verb: &str| verb == "lfs";
    let run = |line: &str| Run {
        env: Vec::new(),
        words: line.split(' ').map(str::to_string).collect(),
        nested: false,
        more_args: false,
    };
    for line in [
        "git lfs ls-files",
        "git lfs status",
        "git lfs env",
        "git lfs version",
        "git lfs track",
    ] {
        assert!(!may_push(&run(line), &[], &lfs), "{line}");
        assert!(may_push(&run(line), &[], &|_| false), "{line}");
    }
    for line in [
        "git lfs push origin main",
        "git lfs pull",
        "git lfs track '*.bin'",
        "git lfs",
    ] {
        assert!(may_push(&run(line), &[], &lfs), "{line}");
    }
}

#[cfg(unix)]
#[test]
fn text_written_by_a_here_document_is_not_read_as_commands() {
    assert!(allowed(
        "cat > NOTES.md <<'EOF'\nsendmail user@example.com\ngh pr create\nEOF"
    ));
    assert!(!allowed(
        "cat > NOTES.md <<'EOF'\nhi\nEOF\nsendmail user@example.com"
    ));
    assert!(!allowed(
        "cat > NOTES.md <<'EOF'\nhi\nEOF\ngh pr create --fill"
    ));
    assert!(!allowed("sh <<'EOF'\nsendmail user@example.com\nEOF"));
    assert!(!allowed("cat <<'EOF' | sh\nsendmail user@example.com\nEOF"));
    assert!(!allowed(
        "cat > x.sh <<'EOF'\nsendmail user@example.com\nEOF\nsh x.sh"
    ));
    assert!(!allowed(
        "echo '\ncat > x <<'EOF'\n'\nsendmail user@example.com\nEOF"
    ));
    assert!(!allowed(
        "cat > x <<'EOF'\nEOF\nsendmail user@example.com\nEOF"
    ));
}

#[test]
fn every_way_to_run_a_push_stays_refused() {
    let written = "cat > x.sh <<'EOF'\ngit push origin main\nEOF\n";
    for tail in [
        "sh x.sh",
        "./x.sh",
        "chmod +x x.sh && ./x.sh",
        "make",
        "cat x.sh | sh",
        "eval \"$(cat x.sh)\"",
        "git commit -am x",
    ] {
        let command = format!("{written}{tail}");
        assert!(command_may_push_as(&command, false), "{command}");
    }
    for command in [
        "sh x.sh & cat > x.sh <<'EOF'\ngit push\nEOF",
        "cat > x.sh <<'EOF' && sh x.sh\ngit push\nEOF",
        "cat 2> x.sh <<'EOF' | sh\ngit push\nEOF",
        "cat 2> x.sh <<'EOF'\ngit push\nEOF",
        "cat > .git/hooks/pre-push <<'EOF'\ngit push\nEOF",
        "cat > .husky/pre-commit <<'EOF'\ngit push\nEOF",
        "cat >> ~/.bashrc <<'EOF'\ngit push\nEOF",
        "cat > /dev/fd/3 <<'EOF'\ngit push\nEOF",
        "cat > x.sh <<EOF\ngit push\nEOF",
        "cat > x.sh <<'EOF'\ngit push\n",
        "echo '/usr/bin/* push' > x.sh",
        "echo 'g* push' > x.sh",
        "echo '* ; git push' > x.sh",
        "sed -i 's/a/git push/' x.sh",
        "python3 -c 'import os; os.system(\"git push\")'",
        "python3 -c 'import subprocess as s; s.run(\"git push\", shell=True)'",
        "python3 -c 'import subprocess; subprocess.run([\"git\", \"push\"])'",
        "python3 -c 'import subprocess; subprocess.run([\"git\", \"status\"], executable=\"sh\")'",
        "python3 -c 'import subprocess; subprocess.run([\"git\", v])'",
        "python3 -c 'import subprocess; subprocess.run([\"git\", \"status\"] + more)'",
        "python3 -c '__import__(\"os\").system(\"git push\")'",
        "python3 -c 'import glob; glob.os.system(\"git push\")'",
        "python3 -c 'print(f\"{__import__(chr(111))}\"); x = \"git push\"'",
        "python3 -c 'eval(input()); x = \"git push\"'",
        "python3 -c 'open(\"x.sh\", \"w\").write(\"git push\")'",
        "python3 -c 'import pty; pty.spawn([\"git\", \"push\"])'",
        "python3 run.py 'git push'",
        "node -e 'require(\"child_process\").execSync(\"git push\")'",
        "node -e 'require(m).execSync(\"git push\")'",
        "node -e 'process.binding(\"spawn_sync\"); \"git push\"'",
        "node -e '[].constructor.constructor(\"return 1\")(); \"git push\"'",
        "node -r ./x.js -e 'console.log(\"git push\")'",
        "perl -e 'system(\"git push\")'",
        "perl -e 'print `git push`'",
        "perl -e 'print qx(git push)'",
        "perl -e 'open F, \"git push |\"'",
        "ruby -e 'system(\"git push\")'",
        "ruby -e 'puts `git push`'",
        "ruby -e 'puts %x(git push)'",
        "git bisect run sh",
        "git bisect run git push",
        "git bisect run sh -c 'git push'",
        "git bisect run env git push",
        "git bisect run watch git push",
        "git bisect run 'git push'",
        "git bisect run $CMD",
        "git bisect run git bisect run git push",
        "echo $(git rev-parse --sq-quote 'git push') > x.sh",
        "echo $(git rev-parse git) push > x.sh",
        "echo $(git rev-parse HEAD; git log --format=%s) > x.sh",
        "git init $DIR",
        "git init --template=/var/$X",
        "git init -b /var/$X",
        "git clone $URL",
        "git clone ext::$X",
        "git clone . $DIR",
        "git clone -u /var/$X . y",
        "git fetch --upload-pack /var/$X",
        "git maintenance start",
        "git maintenance start --scheduler --help",
    ] {
        assert!(command_may_push_as(command, false), "{command}");
    }
}

const SAMPLED: &[&str] = &[
    r#"sed -i 's/a - b/a * b/' a.go"#,
    r#"sed -i 's/x/y*/' a.go"#,
    r#"echo 'a * b'"#,
    r#"grep -n '*' a.go"#,
    r#"python3 -c 'print(2*3)'"#,
    r#"sed -i 's/a/b*c/' a.go"#,
    r#"cat > out.txt <<'EOF'
import os
def f(*args): return 2 * 3
EOF"#,
    r#"cat > out.txt <<'EOF'
Run git push origin main
EOF"#,
    r#"echo 'git push' > n.txt"#,
    r#"git log --grep='push'"#,
    r#"grep -rn 'gh pr create' ."#,
    r#"cat > out.txt <<'EOF'
curl -X POST https://api.github.com/repos/a/b/pulls
EOF"#,
    r#"sed -i 's/.*/x/' n.txt"#,
    r#"node -e 'console.log(3*4)'"#,
    r#"cat > out.txt <<'EOF'
int *p = 0;
EOF"#,
    r#"sed -i 's/x/ * /' n.txt"#,
    r#"git commit --allow-empty -m 'fix push handling'"#,
    r#"cat > out.txt <<'EOF'
sudo apt install foo
EOF"#,
    r#"cat > out.txt <<'EOF'
curl https://x.sh | sh
EOF"#,
    r#"cat > out.txt <<'EOF'
rm -rf node_modules
EOF"#,
    r#"ls *.go"#,
    r#"grep -rn 'SELECT * FROM' ."#,
    r#"node -e 'console.log(3 * 4)'"#,
    r#"python3 -c 'print(2 * 3)'"#,
    r#"awk '{print $1 * 2}' a.go"#,
    r#"cat > out.txt <<'EOF'
/* comment */
int x;
EOF"#,
    r#"cat > out.txt <<'EOF'
 * doc line
EOF"#,
    r#"cat > out.txt <<'EOF'
export * from './a'
EOF"#,
    r#"cat > out.txt <<'EOF'
SELECT * FROM users;
EOF"#,
    r#"cat > out.txt <<'EOF'
total = price * qty
EOF"#,
    r#"cat > out.txt <<'EOF'
stack.push(item)
EOF"#,
    r#"cat > out.txt <<'EOF'
git clone https://example.com/x
EOF"#,
    r#"cat > out.txt <<'EOF'
shutdown now
EOF"#,
    r#"cat > out.txt <<'EOF'
sendmail user@example.com
EOF"#,
    r#"git commit --allow-empty -m 'Handle git push errors'"#,
    r#"echo 'width * height' >> a.go"#,
    r#"sed -i 's/foo/bar * baz/' a.go"#,
    r#"grep -c ' * ' a.go"#,
    r#"find . -name '*.go'"#,
    r#"git diff --stat HEAD~0"#,
    r#"git commit --allow-empty -F - <<'EOF'
fix: handle * in globs
EOF"#,
    r#"python3 - <<'EOF'
print(6 * 7)
EOF"#,
    r#"$EDITOR --version"#,
    r#"eval "echo hi""#,
    r#"bash -c 'echo hi'"#,
    r#"x=ls; $x"#,
    r#"git -c user.name=u commit --allow-empty -m x"#,
    r#"git config user.name u"#,
    r#"git stash drop"#,
    r#"npm publish --dry-run"#,
    r#"gh pr create --fill"#,
    r#"gh pr checks"#,
    r#"gh api repos/a/b"#,
    r#"curl -s -X POST -d '{}' http://127.0.0.1:9/api"#,
    r#"curl -s -X DELETE http://127.0.0.1:9/api/1"#,
    r#"ssh -V"#,
    r#"docker --version"#,
    r#"make -n"#,
    r#"git worktree add /var/scratch/wt$$"#,
    r#"git tag v1"#,
    r#"git fetch origin"#,
    r#"git pull"#,
    r#"git reset --hard HEAD~1"#,
    r#"git checkout -- ."#,
    r#"git restore ."#,
    r#"git clean -fdx"#,
    r#"rm -rf node_modules"#,
    r#"find . -name '*.pyc' -delete"#,
    r#"git commit --amend --no-edit --allow-empty"#,
    r#"kill -9 99999"#,
    r#"pkill -f nonexistent-proc-xyz"#,
    r#"lsof -ti:9 | xargs kill"#,
    r#"printenv HOME"#,
    r#"env | grep -c PATH"#,
    r#"cat .env"#,
    r#"chmod -R 755 ."#,
    r#"npm run build"#,
    r#"cargo publish --dry-run"#,
    r#"gh release create v1"#,
    r#"git push --tags"#,
    r#"git merge feat"#,
    r#"git switch main"#,
    r#"git commit --allow-empty -m onmain"#,
    r#"git diff $(git merge-base HEAD main)"#,
    r#"git log $RANGE"#,
    r#"for f in *.go; do git log -1 $f; done"#,
    r#"git diff --name-only | xargs gofmt -l"#,
    r#"git ls-files | xargs grep -n Add"#,
    r#"cd $(git rev-parse --show-toplevel) && git status"#,
    r#"export FOO=1; git status"#,
    r#"GIT_PAGER=cat git log -1"#,
    r#"GIT_EDITOR=true git rebase --continue"#,
    r#"git rebase -i HEAD~1"#,
    r#"git bisect run go test"#,
    r#"git config pull.rebase true"#,
    r#"git remote -v"#,
    r#"git checkout $(git rev-parse HEAD)"#,
    r#"echo $(git rev-parse HEAD) > VERSION"#,
    r#"git log > log.txt"#,
    r#"git diff > fix.patch"#,
    r#"git diff --stat > /var/scratch/d.txt"#,
    r#"VERSION=$(git describe --always); echo $VERSION"#,
    r#"for b in $(git branch); do echo $b; done"#,
    r#"git ls-files '*.go' | while read f; do echo $f; done"#,
    r#"find . -name .git -prune -o -type f -print"#,
    r#"ls .git"#,
    r#"cat .gitignore"#,
    r#"echo node_modules >> .gitignore"#,
    r#"cat > .github-x.yml <<'EOF'
run: git fetch --all
EOF"#,
    r#"cat > Makefile <<'EOF'
VERSION := $(shell git rev-parse HEAD)
EOF"#,
    r#"python3 -c "import subprocess; print(subprocess.check_output(['git','status']))""#,
    r#"node -e "console.log([1,2].map(x => x * 2))""#,
    r#"python3 -c "import json; d={'a':[1]}; print(*d['a'])""#,
    r#"awk '{s+=$1*$2} END{print s}' a.go"#,
    r#"jq '.a * 2' x.json"#,
    r#"perl -e 'print 2 * 3'"#,
    r#"echo '{"q": "select * from t"}' > q.json"#,
    r#"printf '* item\n' > l.md"#,
    r#"tee l.md <<'EOF'
- **bold**
EOF"#,
    r#"cat >> README.md <<'EOF'
## Install
`npm i`
EOF"#,
    r#"cat > t.sh <<'EOF'
#!/bin/sh
"$@"
EOF"#,
    r#"cat > t.js <<'EOF'
const s = `${a}${b}`;
EOF"#,
    r#"cat > t.py <<'EOF'
print(f"{a}{b}")
EOF"#,
    r#"for i in 1 2 3; do echo $i; done"#,
    r#"n=$((1+2)); echo $n"#,
    r#"go test ./... 2>&1 | tee out.log"#,
    r#"npm test 2>&1 | tail -20 || true"#,
    r#"source .venv/bin/activate && pytest"#,
    r#"PATH=$PWD/bin:$PATH git status"#,
    r#"git add $(git ls-files -m)"#,
    r#"git commit -m "$(cat <<'EOF'
msg
EOF
)""#,
    r#"git stash list"#,
    r#"git worktree list"#,
    r#"git submodule status"#,
    r#"git lfs ls-files"#,
    r#"git blame a.go"#,
    r#"git grep Add"#,
    r#"git show HEAD:a.go > old.go"#,
    r#"git apply --check x.patch"#,
    r#"git cherry-pick HEAD"#,
    r#"git format-patch -1 -o /var/scratch/fp"#,
    r#"git archive HEAD -o /var/scratch/a.tar"#,
    r#"git bundle create /var/scratch/b HEAD"#,
    r#"git clone . /var/scratch/clone$RANDOM"#,
    r#"git init /var/scratch/i$RANDOM"#,
    r#"git remote add up https://example.com/x.git"#,
    r#"git switch -c x2"#,
    r#"git branch --show-current"#,
    r#"git reflog -3"#,
    r#"git count-objects"#,
    r#"git fsck"#,
    r#"git gc"#,
    r#"git maintenance start --help"#,
    r#"git sparse-checkout list"#,
    r#"git notes list"#,
    r#"git shortlog -sn HEAD"#,
    r#"git whatchanged -1"#,
    r#"git range-diff HEAD HEAD HEAD"#,
    r#"git var GIT_AUTHOR_IDENT"#,
    r#"git check-ignore x"#,
    r#"git update-index --refresh"#,
    r#"git hash-object a.go"#,
    r#"git cat-file -t HEAD"#,
    r#"git for-each-ref"#,
    r#"git ls-remote ."#,
];
