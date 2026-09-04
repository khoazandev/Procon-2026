import torch
import torch.nn as nn
import torch.nn.functional as F

class SEBlock(nn.Module):
    """
    Squeeze-and-Excitation Channel Attention Block for Hexagon Tensors.
    Dynamically recalibrates channel-wise feature responses by modeling interdependencies between channels.
    """
    def __init__(self, channels: int, reduction: int = 8):
        super().__init__()
        reduced_channels = max(8, channels // reduction)
        self.fc1 = nn.Linear(channels, reduced_channels, bias=False)
        self.fc2 = nn.Linear(reduced_channels, channels, bias=False)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        b, c, _, _ = x.size()
        # Squeeze: Global Spatial Average Pooling
        y = F.adaptive_avg_pool2d(x, 1).view(b, c)
        # Excitation: Two-layer MLP with Sigmoid activation
        y = F.relu(self.fc1(y))
        y = torch.sigmoid(self.fc2(y)).view(b, c, 1, 1)
        return x * y

class HexResidualBlock(nn.Module):
    """
    High-capacity Hexagonal Residual Block with Skip Connection and Squeeze-and-Excitation.
    """
    def __init__(self, channels: int, reduction: int = 8):
        super().__init__()
        self.conv1 = nn.Conv2d(channels, channels, kernel_size=3, padding=1, bias=False)
        self.bn1 = nn.BatchNorm2d(channels)
        self.conv2 = nn.Conv2d(channels, channels, kernel_size=3, padding=1, bias=False)
        self.bn2 = nn.BatchNorm2d(channels)
        self.se = SEBlock(channels, reduction=reduction)

    def forward(self, x: torch.Tensor) -> torch.Tensor:
        residual = x
        out = F.relu(self.bn1(self.conv1(x)))
        out = self.bn2(self.conv2(out))
        out = self.se(out)
        out += residual
        return F.relu(out)

class HexudonDualHeadNet(nn.Module):
    """
    Grandmaster-Pro SE-ResNet Architecture for Procon-2026 HEXUDON.
    - 4.7 Million Parameters (128 Channels Wide Feature Backbone).
    - 8 Deep Hexagonal Residual Blocks with Multi-Channel Spatial Attention.
    - Multi-Layer Policy Head & Value Head for Deep Tactical Evaluation.
    """
    def __init__(
        self,
        in_channels: int = 12,
        num_actions: int = 7,
        channels: int = 128,
        num_blocks: int = 8,
    ):
        super().__init__()
        self.channels = channels
        self.num_blocks = num_blocks

        # Input Stem (Maps 12 input spatial channels to 128 wide feature map)
        self.stem_conv = nn.Conv2d(in_channels, channels, kernel_size=3, padding=1, bias=False)
        self.stem_bn = nn.BatchNorm2d(channels)

        # 8 Deep Residual Blocks with SE-Attention
        self.blocks = nn.ModuleList([
            HexResidualBlock(channels, reduction=8) for _ in range(num_blocks)
        ])

        # Global spatial aggregation (Handles any map dimensions 8x8 to 32x32)
        self.pool = nn.AdaptiveAvgPool2d((4, 4))
        flat_dim = channels * 4 * 4  # 128 * 16 = 2048

        # Deep Policy Head (512 -> 256 -> 7)
        self.policy_fc1 = nn.Linear(flat_dim, 512)
        self.policy_norm1 = nn.LayerNorm(512)
        self.policy_fc2 = nn.Linear(512, 256)
        self.policy_norm2 = nn.LayerNorm(256)
        self.policy_out = nn.Linear(256, num_actions)

        # Deep Value Head (512 -> 128 -> 1)
        self.value_fc1 = nn.Linear(flat_dim, 512)
        self.value_norm1 = nn.LayerNorm(512)
        self.value_fc2 = nn.Linear(512, 128)
        self.value_norm2 = nn.LayerNorm(128)
        self.value_out = nn.Linear(128, 1)

    def forward(self, x: torch.Tensor) -> tuple[torch.Tensor, torch.Tensor]:
        # Stem
        x = F.relu(self.stem_bn(self.stem_conv(x)))

        # 8 Residual Blocks
        for block in self.blocks:
            x = block(x)

        # Spatial Pooling
        x_pool = self.pool(x)
        x_flat = x_pool.view(x_pool.size(0), -1)

        # Policy Head
        p = F.relu(self.policy_norm1(self.policy_fc1(x_flat)))
        p = F.relu(self.policy_norm2(self.policy_fc2(p)))
        policy_logits = self.policy_out(p)

        # Value Head
        v = F.relu(self.value_norm1(self.value_fc1(x_flat)))
        v = F.relu(self.value_norm2(self.value_fc2(v)))
        value = torch.tanh(self.value_out(v))

        return policy_logits, value

    def get_total_parameters(self) -> int:
        return sum(p.numel() for p in self.parameters() if p.requires_grad)

def get_optimal_device() -> torch.device:
    """Returns CUDA device if available, otherwise CPU."""
    if torch.cuda.is_available():
        return torch.device("cuda")
    return torch.device("cpu")
