// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { afterEach, expect, it, vi } from 'vitest'
import { CONFIG_KEYS } from '~/lib/config-keys'
import { deleteConfig, writeConfig } from '~/lib/config-store'
import { m } from '~/paraglide/messages.js'
import { RemoteSection } from './remote'
import type { SettingsViewModel } from './shared'

afterEach(() => {
	cleanup()
	deleteConfig(CONFIG_KEYS.remoteUrl)
	deleteConfig(CONFIG_KEYS.remoteApiKey)
})

it('cleans the saved server while transcription is local and blocks cleanup for unsaved edits', async () => {
	const url = 'http://server:8080'
	writeConfig(CONFIG_KEYS.remoteUrl, url)
	writeConfig(CONFIG_KEYS.remoteApiKey, 'saved')
	const clearRemoteTranscriptionFiles = vi.fn(async () => ({ removed_files: 2, removed_bytes: 512 }))
	const vm = { preference: { displayLanguage: 'en-US', remoteEnabled: false }, clearRemoteTranscriptionFiles } as unknown as SettingsViewModel
	render(<RemoteSection vm={vm} />)

	const button = screen.getByRole('button', { name: m.remoteCleanFiles() }) as HTMLButtonElement
	fireEvent.change(screen.getByLabelText(m.remoteServerUrl()), { target: { value: 'http://other:8080' } })
	expect(button.disabled).toBe(true)
	fireEvent.click(button)
	expect(clearRemoteTranscriptionFiles).not.toHaveBeenCalled()
	fireEvent.change(screen.getByLabelText(m.remoteServerUrl()), { target: { value: url } })
	fireEvent.change(screen.getByLabelText(m.apiKey()), { target: { value: 'changed' } })
	expect(button.disabled).toBe(true)
	fireEvent.change(screen.getByLabelText(m.apiKey()), { target: { value: 'saved' } })
	fireEvent.click(button)
	expect(await screen.findByText(m.remoteCleanupResult({ count: 2, bytes: '512' }))).toBeTruthy()
	expect(clearRemoteTranscriptionFiles).toHaveBeenCalledWith()
})
