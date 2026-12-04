import { useState } from 'react'
import { Button } from '~/components/ui/button'
import { Input } from '~/components/ui/input'
import { Switch } from '~/components/ui/switch'
import { CONFIG_KEYS } from '~/lib/config-keys'
import { readConfig, writeConfig } from '~/lib/config-store'
import type { ModelMetadata } from '~/lib/model'
import { m } from '~/paraglide/messages.js'
import { SettingsField, SettingsGroup, SettingsRow, type SettingsViewModel } from './shared'

export function RemoteSection({ vm }: { vm: SettingsViewModel }) {
	const [url, setUrl] = useState(() => readConfig(CONFIG_KEYS.remoteUrl, ''))
	const [apiKey, setApiKey] = useState(() => readConfig(CONFIG_KEYS.remoteApiKey, ''))
	const [testing, setTesting] = useState(false)
	const [result, setResult] = useState<ModelMetadata | null>(null)
	const [error, setError] = useState('')
	const capabilities = result?.capabilities

	function saveConnection() {
		// Apply both fields together, so editing the hostname never sends a key mid-keystroke.
		writeConfig(CONFIG_KEYS.remoteUrl, url.trim())
		writeConfig(CONFIG_KEYS.remoteApiKey, apiKey.trim())
	}

	async function testConnection() {
		setTesting(true)
		setResult(null)
		setError('')
		try {
			const model = await vm.testRemoteServer(url.trim(), apiKey.trim())
			saveConnection()
			setResult(model)
			if (vm.preference.remoteEnabled) vm.preference.setModelMetadata(model)
		} catch (cause) {
			setError(typeof cause === 'object' && cause !== null && 'message' in cause ? String(cause.message) : String(cause))
		} finally {
			setTesting(false)
		}
	}

	function resetResult() {
		setResult(null)
		setError('')
	}

	return (
		<SettingsGroup>
			<SettingsRow label={m.useRemoteServer()} description={m.remoteServerHint()} clampDescription={false}>
				<Switch
					aria-label={m.useRemoteServer()}
					checked={vm.preference.remoteEnabled}
					disabled={testing || (!vm.preference.remoteEnabled && !url.trim())}
					onCheckedChange={(enabled) => {
						if (enabled) saveConnection()
						writeConfig(CONFIG_KEYS.remoteEnabled, enabled)
					}}
				/>
			</SettingsRow>
			<SettingsField label={<label htmlFor="remote-server-url">{m.remoteServerUrl()}</label>}>
				<Input
					id="remote-server-url"
					type="url"
					dir="ltr"
					value={url}
					placeholder="http://100.x.y.z:8080"
					disabled={testing}
					onChange={(event) => {
						setUrl(event.target.value)
						resetResult()
					}}
				/>
			</SettingsField>
			<SettingsField label={<label htmlFor="remote-server-key">{m.apiKey()}</label>}>
				<Input
					id="remote-server-key"
					type="password"
					dir="ltr"
					autoComplete="off"
					value={apiKey}
					disabled={testing}
					onChange={(event) => {
						setApiKey(event.target.value)
						resetResult()
					}}
				/>
			</SettingsField>
			<SettingsField>
				<Button variant="outline" size="sm" disabled={testing || !url.trim()} onClick={() => void testConnection()}>
					{testing ? m.checkLoading() : m.remoteTestSave()}
				</Button>
				<div aria-live="polite">
					{result && capabilities && (
						<div className="space-y-1 text-sm">
							<p>{m.remoteConnected({ model: result.name ?? capabilities.engine })}</p>
							<p className="text-xs text-muted-foreground">
								{[
									m.remoteLanguages({ count: capabilities.languages.length }),
									capabilities.language_detection && m.languageauto(),
									capabilities.streaming && m.remoteStreaming(),
									capabilities.timestamps && m.remoteTimestamps(),
									capabilities.text_prompts && m.prompt(),
									capabilities.translation && m.translateToEnglish(),
								]
									.filter(Boolean)
									.join(' · ')}
							</p>
						</div>
					)}
					{error && <p className="break-words text-sm text-destructive">{error}</p>}
				</div>
			</SettingsField>
		</SettingsGroup>
	)
}
