# Try a review from start to finish

Practice reviewing two changes to the same file in a temporary Git project. Compare what nit shows with Git's own output, then optionally ask an agent to explain the difference.

You need [nit](../README.md#install), Git, and a shell such as Bash or Zsh. The first exercise works without an agent account.

## Read a staged and an unstaged change

Git calls the changes you have chosen for the next commit **staged**. Edits you make afterward are **unstaged** until you choose them too.

1. Create a temporary folder and open it. Check that `pwd` shows the new folder before continuing.

   ```sh
   project=$(mktemp -d) && cd "$project" && pwd
   ```

2. Create a file and save its first version in Git. The name and email apply only to this commit.

   ```sh
   git init -q
   printf 'def denied(code):\n    return code == 401\n' > audit.py
   git add audit.py
   git -c user.name=Reviewer -c user.email=review@example.invalid commit -qm baseline
   ```

3. Replace `401` with `403` and stage that change. Then edit the file again to accept both codes. Leave this second change unstaged.

   ```sh
   printf 'def denied(code):\n    return code == 403\n' > audit.py
   git add audit.py
   printf 'def denied(code):\n    return code in (401, 403)\n' > audit.py
   nit --agents local .
   ```

4. In nit, type `:changes` and press **Enter**. Select `audit.py`. **Staged** shows `401` changing to `403`. **Unstaged** shows `401` coming back alongside `403`. Press **Enter** to open the file on disk.
5. Press **F4** to open a shell. Run each command and compare its output with the matching change in nit.

   ```sh
   git diff --cached -- audit.py
   git diff -- audit.py
   ```

   The first command shows the staged change. The second shows the unstaged change. Press **F4** again to return to the editor.

### Save an edit and undo it

1. Press **Ctrl+F**, search for `denied`, and press **Enter** to open the match.
2. Press **0** to move to the start of the line. Press **i**, type `#`, then press **Esc** and **Ctrl+S**.
3. In the **F4** shell, run `git diff -- audit.py` again. The first line now starts with `#`.
4. Press **F4** to return. Press **u** to undo the edit and **Ctrl+S** to save. The file should accept both codes again.

### Add a guide to a draft

1. Type `:skills` and press **Enter**. Press **/**, type `research`, and press **Enter** to keep the results.
2. Select a guide, press **Enter** to read it, then press **Esc** to go back.
3. Press **a**. A reference to the guide appears in **Agent Chat**. Leave the draft unsent.
4. Click **Editor**, press **Esc**, and run `:changes`. Both Git changes should still be there.

## Ask an agent to explain the change

This optional step uses your signed-in Codex or Claude account. Review [what an agent can access](SECURITY.md#review-a-repository) before sending any files or questions.

1. Press **Ctrl+Q** to exit nit. From the same temporary folder, choose one command.

   | Agent | Command |
   | --- | --- |
   | Codex with read-only access | `nit --agents codex --codex-sandbox read-only .` |
   | Claude with its usual permissions | `nit --agents claude .` |

2. Select a model in **Agent Ops** and press **Enter**. Send this question.

   > Read audit.py. Which status codes does denied() accept in the working file? Compare them with the staged version. Leave the files unchanged.

3. Open **Artifacts** and select **REPLY**. The answer should name `401` and `403` in the file on disk and only `403` in the staged version. If the agent could not start, check **Diag** for the provider's message.

## Check your own workflow

Try these checks in a disposable project.

| Try this | What to check |
| --- | --- |
| Leave an edit unsaved and change the same file in another terminal. | nit keeps your edit and reports the outside change. |
| Open a folder, edit two files, and run `:wq` on one. | The other file still has its unsaved edits. |
| On Unix, save through a symbolic link to an executable with permissions `0700` (only the owner can read, write, or run it). | The link still points to the edited file and the permissions stay `0700`. |
| Switch between the editor, the terminal tab, and the **F4** popup. | Typing and pasting reach the selected area. A command can keep running while the popup is hidden. |
| Give a [team of agents](SWARM.md) a custom test command. | Compare the command, result, and final report in **Artifacts** with your own test run. |

Press **F1** for help, or see the [keyboard and mouse controls](KEYBINDINGS.md).
