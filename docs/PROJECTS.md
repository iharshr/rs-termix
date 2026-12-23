# Terraform and Ansible projects

Open **Projects** in the desktop sidebar. For the embedded browser, start the local runtime with the command below and open the full private URL it prints.

```sh
rs-termix serve --enable-projects
```

This permission gives the authenticated browser access to supported files and reviewed commands under the runtime user's account. Keep the URL private and the runtime on loopback. Projects works independently of the SSH terminal, VPN and Docker switches.

## Connect a project

| Source | What to enter | Where edits go |
| --- | --- | --- |
| Local directory | An absolute folder path. Desktop also offers **Folder** and **File** pickers. | That folder on the computer running rs-termix |
| Existing Git checkout | The absolute path of your working tree, including any uncommitted changes | The selected working tree |
| Public GitHub repository | `owner/repository` or its HTTPS URL, with an optional branch or tag | A new private directory under `projects` beside the SQLite database |
| Private GitHub repository | The same entry plus the separate read credentials described below | A new directory on the runtime machine |

GitHub requires Git on the runtime's PATH. rs-termix requests one shallow checkout, disables interactive prompts, system and global Git configuration, redirect following, hooks and recursive submodules. The application never pushes, force-updates or discards a checkout. To continue work, select the existing local path from **Recent**. Entering a GitHub URL again makes a separate working tree. Take particular care with Terraform local state. A new checkout will not contain the state from an earlier deployment.

For a private repository, configure `RS_TERMIX_PROJECTS_GITHUB_REPO` with the exact `owner/repository` and provide `RS_TERMIX_PROJECTS_GITHUB_TOKEN` via the runtime's environment. Use read-only access limited to the selected repository. The credential is supplied to the HTTPS clone through the child environment. Keep credentials out of the URL. These variables are independent of encrypted profile sync. An existing checkout is also useful when you already have a Git credential workflow.

## Edit safely

![Browser visual editor with a synthetic Terraform resource](images/web-projects.png)

1. Select a file. Opening and inspecting source does not run Terraform, providers, inventory plugins or playbooks.
2. **Visual editor** shows common block headings and simple one-line assignments. Edit the literal as written, including quotes. The form preserves indentation, trailing comments and surrounding lines. **Source** handles complex expressions, templates and structural changes. Refresh the fields after editing source.
3. Choose **Review save**. Compare the saved and proposed source. Approval writes just that file. A revision check prevents overwriting an intervening edit detected on disk. If another program has edited the file, copy your draft before discarding it and reloading the file.
4. A save clears any saved deployment preview. Commit and publish changes using your normal Git workflow. Check the diff for credentials and state first.

The editor supports existing UTF-8 files up to 256 KiB with extensions `.tf`, `.tfvars`, `.yaml`, `.yml`, `.ini`, plus inventories named `hosts` or `inventory`. The form shows up to 250 entries. It uses a conservative line scan and does not understand every HCL, YAML or INI construct. Use source to confirm the exact text. Discovery is limited to 1,000 supported files and 20,000 directory entries. Choose a smaller root if necessary.

## Run only trusted projects

**Project code executes with the runtime user's privileges.** Inspect configuration, dependencies, target accounts, active workspaces and host identities first. Trust applies to the whole project, including implicit configuration and executable plugins. A CLI can access files and the network. The app does not sandbox it. Use an isolated, least-privileged controller for unfamiliar code. Avoid concurrent edits and independent runs.

The runtime uses installed tools on demand. Place `terraform` and/or `ansible-playbook` on the runtime's PATH outside the project. The web browser does not need a local copy if it is viewing a separate runtime. Use a supported Unix control environment for Ansible. Windows users can run the web runtime and tools together inside a Linux environment such as WSL. An SSH profile cannot yet act as the project runner.

Select the trust checkbox to request a review. Inspect the exact path, scope, installed executable, snapshot and effect before approval. Each review is valid once for two minutes. One job runs at a time. The runtime can keep the last successful plan or check for up to ten minutes. Another tool execution or a successful edit replaces that preview. Wait for long operations to finish. A lost connection or shutdown can leave changes in progress. Verify actual state before retrying.

### Terraform

![Native visual fields and a real plan for a disposable Terraform resource](images/desktop-projects.png)

- Select a `.tf` or `.tfvars` file in the intended root. Commands operate on **the whole containing directory**. Selecting a variables file also passes it explicitly to the plan.
- Review **init** to initialize the backend and install dependencies. This may change the lock file. **Validate** checks an initialized configuration.
- **Plan** creates a protected temporary saved plan. The projection lists changed resources, groups action counts in the browser, and distinguishes create, update, delete, replace and read. String instance keys and all planned values are withheld. An empty resource list can still mean changes to outputs.
- Inspect replacements and deletions. **Apply** requires its own approval and uses the exact saved plan. The runtime checks the project inputs, tool and saved bytes again. It never replans on apply. After failure or expiry, generate a fresh plan.

The installed CLI chooses the backend, workspace and effective identity. Confirm those independently. The snapshot cannot detect every change to external credential files, accounts, dynamic data or dependencies outside the root. [Saved Terraform plans](https://developer.hashicorp.com/terraform/cli/commands/plan) and [JSON output](https://developer.hashicorp.com/terraform/cli/commands/show) can contain sensitive values. The runtime keeps a plan outside the checkout, removes it on normal expiry or disposal, and leaves backend state where Terraform manages it. After an abrupt termination, check the runtime's temporary directory for abandoned `rs-termix-plan-*` folders.

### Ansible

- Choose a YAML playbook, a separate inventory file in the project, a host or group limit, and optional comma-separated tags. **all** includes every matched host. The CLI starts in the playbook directory.
- Review **syntax**, then **check**. Review the aggregate counts for successful, changed, failed, unreachable and skipped tasks. A check with no matched-host recap cannot authorize execution.
- **Run** requires a successful matching check plus fresh approval. Changing the playbook, inventory, limit or tags requires another check. The inventory may resolve differently at execution time.

[Ansible check mode](https://docs.ansible.com/projects/ansible/latest/playbook_guide/playbooks_checkmode.html) is incomplete and tasks may override it. Delegated tasks may affect systems outside the host limit. The editor flags some overrides, delegation and includes by line number. It cannot prove a playbook safe. Use a narrow test limit before a wider deployment.

## AI and storage

**Prepare AI context** on web or **AI draft** on desktop opens the existing chat. Review the draft before choosing **Send**. The draft uses counts, selected structural warnings and the last matching job outcome. It excludes file contents, paths, resource addresses, host names, credentials and raw logs. Add only details you are comfortable sharing with the configured provider. Copy proposed edits into the draft, review them and generate a new preview. AI cannot approve or run operations.

SQLite stores the last twelve local project paths. Source files remain on disk. Project paths, plan files, job results and credentials stay outside profile sync. Runs use an explicit environment allowlist for OS settings, the SSH agent and common cloud credentials. Project secrets in local files still require normal filesystem protection. Status and approvals live in memory. The editor rejects linked files. Execution rejects special files or links in the scanned tree, caps scanned file content at 2 GiB and caps captured tool output at 8 MiB. The runtime reports a timeout after 30 minutes per CLI invocation. Descendant processes and remote effects can outlive the tool.

See the [implementation roadmap](ROADMAP.md#m7--optional-extensions) for remote execution, attribute-level plan review, host-by-task events and publication workflows.
