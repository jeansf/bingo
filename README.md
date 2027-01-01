# Bingo ao Vivo — 100% WebAssembly + PeerJS

Jogo de Bingo multiplayer P2P em tempo real rodando diretamente no navegador com **Rust WebAssembly (`wasm-bindgen` + `web-sys`)** e **PeerJS (WebRTC)**.

## Funcionalidades

- **Salas em tempo real via PeerJS**: crie uma sala com código curto ou link direto (`?sala=CODIGO`) sem precisar de servidor próprio.
- **Dono da Sala (Apresentador) + Jogador**: o dono da sala sorteia os números (manual ou automático a cada 5s / 8s) e também pode pegar uma cartela para jogar junto.
- **Notificações instantâneas**: ao sortear um número, todos os jogadores recebem banner animado, aviso sonoro sintetizado em Web Audio API (com destaque se o número está na cartela) e opção de notificação do navegador.
- **Marcação manual validada**: o jogador clica para carimbar sua cartela; o motor em WebAssembly impede marcar números que ainda não foram sorteados e valida o Bingo (Linha/Coluna/Diagonal ou Cartela Cheia).
- **100% WebAssembly**: lógica do jogo, geração de cartelas, protocolo P2P, áudio, confetes em canvas e interface DOM rodam no módulo `.wasm`.

## Desenvolvimento local

```bash
chmod +x build-pages.sh
./build-pages.sh
python3 -m http.server 8080 --directory docs
```

Acesse `http://localhost:8080`.
