# Terraform and Ansible projects

Open **Projects** in the sidebar. The desktop and browser screens work the same way, but some controls have other names; this guide gives the desktop name where it differs. For the browser, start the runtime with project access and open the full private URL it prints.

```sh
rs-termix serve --enable-projects
```

This gives the authenticated browser session access to supported files and to commands under the runtime user's account. Keep the URL private and the runtime on loopback. Projects is separate from the terminal, VPN and Docker switches.

The 0.4.0 screens have not been run against real Terraform or Ansible. They were tested on Linux with stand-in tools. Windows and macOS code was linted and never run.

## Connect a project

In the browser, enter **Project location** and, for GitHub, an optional **Git branch**. Then **Connect project**. On desktop, enter the folder or repository in the top field, or use **Folder…** or **File…**, set **Branch** if you need one and choose **Open / clone**.

| Source | What to enter | Where edits go |
| --- | --- | --- |
| Local folder or Git checkout | An absolute folder path | That folder on the computer running rs-termix |
| Public GitHub repository | `owner/repository` or its HTTPS URL | A new private directory under `projects` beside the SQLite database |
| Private GitHub repository | The same, plus the read credentials below | A new directory on the runtime machine |

GitHub needs Git. The clone is shallow, without prompts, system or global Git configuration, redirects, hooks or submodules. rs-termix never pushes, force-updates or discards a checkout. Entering a GitHub URL again makes a separate checkout. To continue work, choose the folder from **Recent projects**, which keeps the last twelve paths. The desktop shows up to five of them, before a project is open. Take care with Terraform local state: a new checkout does not contain it.

For a private repository, set `RS_TERMIX_PROJECTS_GITHUB_REPO` to the exact `owner/repository` and `RS_TERMIX_PROJECTS_GITHUB_TOKEN` to a read-only token for it, in the runtime's environment. Do not put credentials in the URL.

## Edit

Opening a file runs nothing. The browser views are **Visual editor**, **Source** and **Changes**. The visual editor changes simple one-line values and keeps indentation and comments. Use **Source** for expressions and structure, then **Refresh fields**. On desktop one button switches between **Visual editor** and **View source**, and the fields are reloaded with **Refresh form**.

**Review save** shows before and after. **Save file** writes only that file and refuses if the file changed on disk. A save ends the last plan. Commit and publish with your normal Git workflow.

Supported files are UTF-8 up to 256 KiB: `.tf`, `.tfvars`, `.yaml`, `.yml`, `.ini`, and `hosts` or `inventory`. A project can list up to 1,000 of them.

## Tools

The runtime uses `terraform`, `ansible-playbook` and `git` from its `PATH`, then from common install locations. The screen shows which were found and their versions. **Check again** after installing one. If you changed `PATH`, restart rs-termix. Tools inside the project are not used. Use a Unix controller for Ansible; on Windows run rs-termix inside WSL. A saved SSH profile cannot be a project runner.

## Project trust

**Project code runs with the runtime user's permissions** and is not sandboxed: providers, modules, data sources, playbooks, inventory scripts and plugins. Only run code you know. Check the target accounts, workspaces and hosts first.

The first **Plan** or **Check…** asks **Trust this project?** Trust is stored on this device for that folder and is not synced. The path shows **Trusted** with **Revoke**; on desktop both are in the title row. Nothing runs by itself: no tool starts when you connect, open or save a file.

## Terraform

Select a `.tf` or `.tfvars` file. Commands work on the whole folder that holds it. A selected `.tfvars` file is passed to the plan.

- **Plan** runs in one click once the project is trusted. It runs `terraform init` first if the folder has no `.terraform` or the plan says one is needed, plans to a protected temporary file and reads it back. A dependency lock file may change.
- **Advanced** offers **Init…**, **Validate…** and **Plan only…**. Each asks before it runs.
- The run view shows the totals and the resources: add, change, replace, destroy, read, import and move. Changed attribute names are shown. Values are not.
- **Apply this plan…** appears after a plan with changes. The question names the folder, counts what is added and changed, lists what is replaced and destroyed, and says it cannot be undone automatically. **Apply plan** uses the saved plan and never plans again.

A saved plan can be applied for 30 minutes. It ends earlier when files or tools change, when another run starts or a file is saved. Plan again after a failure.

The plan file stays outside the project and is removed when it expires or is replaced. Folders left by a stopped process are cleared after a day, when project access next starts, on Linux, macOS and Windows. The backend, workspace and identity come from your own Terraform setup. The snapshot cannot see every change to external credentials, dynamic data or modules outside the folder. [Saved plans](https://developer.hashicorp.com/terraform/cli/commands/plan) and their [JSON output](https://developer.hashicorp.com/terraform/cli/commands/show) can hold sensitive values.

## Ansible

Select a playbook, an **Inventory file** from the project, a **Host limit** (**all** includes every matched host) and optional **Tags**.

- **Check…** asks, then runs check mode. **Advanced** offers **Syntax check…** and **Run playbook…**.
- A run needs a successful check with the same playbook, inventory, limit and tags from the last 10 minutes, and its own approval. The question repeats the check's counts. A check that matched no hosts does not count.

[Check mode](https://docs.ansible.com/projects/ansible/latest/playbook_guide/playbooks_checkmode.html) is incomplete and tasks can override it. Delegated tasks can affect systems outside the limit. rs-termix flags some overrides, delegation and includes by line number, and cannot prove a playbook safe. Start with a narrow limit.

## The run view

One job runs at a time. The view shows the step, the elapsed time and the output, with **Cancel run**, **Back to editor** and **Copy output**. After a reload the page finds the running job again. If its status cannot be read, the job may still be running; check the infrastructure before you retry.

Output is the beginning and end of long runs, with terminal codes removed and known secrets and common credential forms masked. Masking is best-effort, so treat output as sensitive. It stays in memory, is not written to disk or logs and is not sent to AI.

### Stopping a tool

The same steps apply to **Cancel run**, the 30 minute limit per tool and closing rs-termix during a run. On Linux and macOS rs-termix sends an interrupt to the tool's process group, so Terraform can finish and release its state lock. A tool still running 30 seconds later is terminated, and killed 5 seconds after that.

An apply gets 10 minutes after the interrupt before the second signal, because Terraform treats a second signal as an order to abort, which can lose state. This also holds while rs-termix closes, so quitting during an apply can leave the process running that long. Other runs get 10 seconds at shutdown.

On Windows only the direct tool process is stopped, and it is killed without an interrupt. A cancelled apply is left to run for up to 10 minutes first. Processes that start their own session are not reached on any system. A stopped run can leave infrastructure partly changed or the state locked. Stopping has not been verified on Windows or macOS.

## AI and storage

**Prepare AI context** (**AI draft →** on desktop) puts a draft in the [assistant](AI-MCP.md) with counts, some structural warnings and the last run's result for that file. It leaves out file contents, paths, resource addresses, host names, credentials and logs. Nothing is sent until you press **Send prompt**. AI cannot approve or run anything.

SQLite keeps the recent project paths and the trusted folders. Source files stay on disk. Plan files, job results and credentials are not synced. Tools receive an allowlist of environment variables: OS settings, the SSH agent, proxies, `TF_VAR_*`, Terraform and Ansible configuration paths, Kubernetes and Vault settings, and common cloud tokens including `GITHUB_TOKEN`. Project code can read all of them. The private repository token above is not passed on. The editor refuses links. Runs refuse special files and links that leave the project, scan at most 2 GiB of files, and stop if the plan JSON passes 8 MiB.

See the [roadmap](ROADMAP.md#m7--optional-extensions) for remote execution and publication workflows.
