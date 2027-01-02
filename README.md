# Bingo ao Vivo — 100% WebAssembly + PeerJS

Jogo de Bingo multiplayer P2P em tempo real rodando diretamente no navegador com **Rust WebAssembly (`wasm-bindgen` + `web-sys`)** e **PeerJS (WebRTC)**.

## Funcionalidades

- **Salas em tempo real via PeerJS**: crie uma sala com código curto ou link direto (`#CODIGO`) sem precisar de servidor próprio.
- **Dono da Sala (Apresentador) + Jogador**: o dono da sala sorteia os números (manual ou automático a cada 5s / 8s) e, antes de começar, escolhe se só apresenta (padrão) ou se pega uma cartela para jogar junto.
- **Notificações instantâneas**: ao sortear um número, todos os jogadores recebem banner animado, aviso sonoro sintetizado em Web Audio API (com destaque se o número está na cartela) e opção de notificação do navegador.
- **Cena 3D em WebGL2, sem bibliotecas**: globo de sorteio com física das 75 bolas, bola 3D na aba Cartela, troféu na vitória e marcadores que caem na cartela. Arraste em volta do globo para girar a câmera.
- **Sem recarregar por acidente**: dentro da sala, puxar a tela para baixo não atualiza a página.
- **Espera e abertura**: quem entra vê a cartela atrás da placa "Aguardando o início do bingo", e a partida abre com "Vamos começar!" na tela de todos (um toque pula). Avisos no topo ficam só para o que pede atenção, como um erro da sala. O botão BINGO! fica apagado e só acende quando a cartela fecha.
- **Globo na mão**: o globo acompanha o dedo ou o mouse. Quem sorteia pode dar um impulso em vez de usar o botão; os outros giram só por diversão.
- **Mesa completa no computador**: a partir de 1024 px, globo, cartela, painel e jogadores ficam lado a lado. No celular são abas ao alcance do polegar, e a cartela encolhe para o botão BINGO! nunca depender de rolagem.
- **Trilho da bola sorteada**: o globo para com o bico para baixo, a portinha abre e a bola cai pelo aro do trilho, rola por uma espiral de latão com o número escondido e só o revela ao cair no copo, ao mesmo tempo em todos os aparelhos (`src/scene/track.rs`).
- **Bandeja dos números que já saíram**: cada número tem um berço na madeira e a bola 3D cai nele depois de anunciada (`src/scene/rack.rs`).
- **Marcadores 3D sobre a cartela**: ficha, bola, moeda, feijão ou carimbo, que caem, quicam e fazem sombra no papel (`src/scene/marks.rs`). A escolha fica guardada no aparelho (`src/marker.rs`); sem WebGL2, entram versões em CSS.
- **"Pela boa"**: quando falta um número, a casa fica destacada e a lista de jogadores mostra quem está mais perto.
- **Marcação manual validada**: o jogador clica para marcar sua cartela; o motor em WebAssembly impede marcar números que ainda não foram sorteados e valida o Bingo (Linha/Coluna/Diagonal ou Cartela Cheia).
- **Cartelas que empatam menos** (`src/deal.rs`): o dono entrega a cada pessoa, na entrada, na troca e a cada rodada, a cartela que menos fecha na mesma bola que as outras da sala. Nunca há duas cartelas iguais, e até três não repetem número nenhum.
- **Convite fácil**: QR code gerado localmente, link direto e compartilhamento nativo do celular.
- **100% WebAssembly**: lógica do jogo, geração de cartelas, protocolo P2P, áudio, física, renderização 3D e interface DOM rodam no módulo `.wasm`.

## Conectividade

- **Relógio de rede único** (`src/link.rs`): uma tentativa por vez, espera exponencial com jitter, sem limite de tentativas.
- **Heartbeat**: ping a cada 4s. Canal mudo por 12s é descartado e refeito; a latência aparece no indicador de sinal e na lista de jogadores.
- **STUN + TURN**: conexão direta quando possível, com retransmissão para redes móveis (CGNAT) e corporativas.
- **Identidade estável** (`src/roster.rs`): nomes repetidos convivem ("Ana", "Ana (2)") e quem volta recupera o próprio lugar.
- **A partida sobrevive à queda da sinalização**: quem já está na sala continua jogando pelos canais P2P abertos.
- **Tela acesa** durante a sala (Wake Lock), porque o celular bloqueado congela a aba e derruba a conexão.

Os retransmissores TURN padrão são os públicos do PeerJS, sem garantia de disponibilidade. Para usar os seus, ou um PeerServer próprio, defina `window.BINGO_NET` em `index.html` (há um exemplo comentado).

## 3D e compatibilidade

O renderizador fica em `src/scene/`. Sem WebGL2, a interface usa o globo em CSS. A cena só redesenha quando algo se move, reduz a qualidade em aparelhos lentos e respeita `prefers-reduced-motion`.

## Desenvolvimento local

```bash
chmod +x build-pages.sh
./build-pages.sh
python3 -m http.server 8080 --directory docs
```

Acesse `http://localhost:8080`.

O site publicado é a pasta `docs/`: rode `./build-pages.sh` e inclua o resultado no commit. Testes: `cargo test`.
